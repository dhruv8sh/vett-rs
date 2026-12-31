//! Agent reviews of pull requests: a run reviews one PR head and produces a draft a human
//! edits and posts.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult};
use crate::ids::{ProjectId, ReviewId};
use crate::project::RepoSlug;

/// A string that names no variant of `what`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{value}` is not a valid {what} (expected one of: {expected})")]
pub struct ParseNameError {
    pub what: &'static str,
    pub value: String,
    pub expected: String,
}

/// `as_str`, `parse`, `ALL`, `Display` and `FromStr` for a fieldless enum.
macro_rules! named_enum {
    ($name:ident, $what:literal, { $($variant:ident => $text:literal),+ $(,)? }) => {
        impl $name {
            pub const ALL: &'static [$name] = &[$(Self::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }

            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.as_str() == s)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = ParseNameError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s).ok_or_else(|| ParseNameError {
                    what: $what,
                    value: s.to_string(),
                    expected: Self::ALL
                        .iter()
                        .map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                })
            }
        }
    };
}

/// How hard the agent thinks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
    Xhigh,
    Max,
}

named_enum!(Effort, "effort", {
    Low => "low",
    Medium => "medium",
    High => "high",
    Xhigh => "xhigh",
    Max => "max",
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Approve,
    RequestChanges,
    Comment,
}

named_enum!(Verdict, "verdict", {
    Approve => "approve",
    RequestChanges => "request_changes",
    Comment => "comment",
});

impl Verdict {
    /// The GitHub review `event`.
    pub fn github_event(self) -> &'static str {
        match self {
            Self::Approve => "APPROVE",
            Self::RequestChanges => "REQUEST_CHANGES",
            Self::Comment => "COMMENT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Major,
    Minor,
    Nit,
}

named_enum!(Severity, "severity", {
    Blocker => "blocker",
    Major => "major",
    Minor => "minor",
    Nit => "nit",
});

/// Which side of the diff a comment is on: `Left` is the base, `Right` the head.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    #[default]
    Right,
}

named_enum!(Side, "side", {
    Left => "left",
    Right => "right",
});

impl Side {
    /// GitHub's `LEFT` / `RIGHT`.
    pub fn github(self) -> &'static str {
        match self {
            Self::Left => "LEFT",
            Self::Right => "RIGHT",
        }
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftComment {
    pub path: String,
    /// 1-based line in the file on `side`.
    pub line: u32,
    #[serde(default)]
    pub side: Side,
    pub body: String,
    pub severity: Severity,
    /// Only included comments are posted. Defaults to true when absent.
    #[serde(default = "yes")]
    pub included: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDraft {
    pub verdict: Verdict,
    pub summary: String,
    #[serde(default)]
    pub comments: Vec<DraftComment>,
}

fn default_agent() -> String {
    crate::agents::DEFAULT.to_string()
}

/// Most agents one review may split its pull request among.
pub const MAX_AGENTS: u32 = 8;

fn one() -> u32 {
    1
}

/// A diff over what one agent reviews: the review did not run, and runs again only with
/// `agents` agents, each reviewing part of the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TooLarge {
    pub diff_bytes: u64,
    /// Most diff one agent reviews.
    pub limit_bytes: u64,
    /// How many agents the diff takes.
    pub agents: u32,
}

impl TooLarge {
    /// Why the review did not run, as its failure reason.
    pub fn reason(&self) -> String {
        let mib = |b: u64| b.div_ceil(1024 * 1024);
        format!(
            "the diff is {} MiB, more than one agent reviews ({} MiB at most): it takes {} \
             agents, each reviewing part of the files",
            mib(self.diff_bytes),
            mib(self.limit_bytes),
            self.agents
        )
    }
}

// A character that may not appear in a draft: a draft is posted under the user's name after
// they confirmed what they saw.
include!("hidden_chars.rs");

fn hidden_char_in(text: &str) -> Option<char> {
    first_hidden(text).map(|(c, _)| c)
}

impl ReviewDraft {
    /// `Invalid` when the verdict is `comment` (kept in the enum only so old rows and clients
    /// still deserialize), when a comment has an empty path or body, or line 0, or when any text holds
    /// a hidden character (see [`is_hidden_at`]).
    pub fn validate(&self) -> CoreResult<()> {
        if self.verdict == Verdict::Comment {
            return Err(CoreError::Invalid {
                message:
                    "a review must approve or request changes; the comment verdict is not allowed"
                        .to_string(),
                hint: Some("choose the approve or request_changes verdict".to_string()),
            });
        }
        if let Some(c) = hidden_char_in(&self.summary) {
            return Err(hidden_error("the summary", c));
        }
        for (i, c) in self.comments.iter().enumerate() {
            if let Some(ch) = hidden_char_in(&c.path).or_else(|| hidden_char_in(&c.body)) {
                return Err(hidden_error(&format!("comment {}", i + 1), ch));
            }
            let problem = if c.path.trim().is_empty() {
                Some("has no path")
            } else if c.line == 0 {
                Some("has line 0 (lines start at 1)")
            } else if c.body.trim().is_empty() {
                Some("has an empty body")
            } else {
                None
            };
            if let Some(problem) = problem {
                return Err(CoreError::Invalid {
                    message: format!("comment {} {problem}", i + 1),
                    hint: None,
                });
            }
        }
        Ok(())
    }

    /// Why GitHub would refuse this draft's review body, if it would: a review that requests
    /// changes needs a summary.
    pub fn missing_summary(&self) -> Option<&'static str> {
        if !self.summary.trim().is_empty() {
            return None;
        }
        match self.verdict {
            Verdict::RequestChanges => Some("requests changes"),
            Verdict::Approve | Verdict::Comment => None,
        }
    }

    /// The comments that will be posted.
    pub fn included(&self) -> impl Iterator<Item = &DraftComment> {
        self.comments.iter().filter(|c| c.included)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Queued,
    Running,
    Drafted,
    Posted,
    Failed,
    Cancelled,
}

named_enum!(ReviewState, "review state", {
    Queued => "queued",
    Running => "running",
    Drafted => "drafted",
    Posted => "posted",
    Failed => "failed",
    Cancelled => "cancelled",
});

impl ReviewState {
    /// `Posted`, `Failed` and `Cancelled` never move.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Posted | Self::Failed | Self::Cancelled)
    }

    /// `Queued`/`Running` hold an agent slot or wait for one; `Drafted` waits for a human.
    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }

    /// `Queued` → `Running`, `Failed`, `Cancelled`; `Running` → `Drafted`, `Failed`,
    /// `Cancelled`, `Queued` (interrupted by a daemon restart); `Drafted` → `Posted`,
    /// `Cancelled` (draft discarded).
    pub fn can_move_to(self, to: Self) -> bool {
        match self {
            Self::Queued => matches!(to, Self::Running | Self::Failed | Self::Cancelled),
            Self::Running => matches!(
                to,
                Self::Drafted | Self::Failed | Self::Cancelled | Self::Queued
            ),
            Self::Drafted => matches!(to, Self::Posted | Self::Cancelled),
            Self::Posted | Self::Failed | Self::Cancelled => false,
        }
    }
}

/// One agent review of one pull request head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRun {
    pub id: ReviewId,
    pub project: ProjectId,
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub base_ref: String,
    /// The commit reviewed. Updated when the fetched head differs from the queued one.
    pub head_sha: String,
    pub effort: Effort,
    pub state: ReviewState,
    pub draft: Option<ReviewDraft>,
    /// Why it failed or was cancelled.
    pub reason: Option<String>,
    pub queued_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub posted_at: Option<Timestamp>,
    /// The review guide given to the agent, as read when the review was started.
    #[serde(default)]
    pub guide: Option<ReviewGuide>,
    /// The model the agent runs with; `None`: the agent's default.
    #[serde(default)]
    pub model: Option<String>,
    /// Its place in the agent queue: the most urgent queued review starts first, then the
    /// oldest.
    #[serde(default)]
    pub priority: crate::task::TaskPriority,
    /// What the agent call cost, once it ended and reported it (micro-dollars).
    #[serde(default)]
    pub cost_micros: Option<u64>,
    /// Started past the daily cost cap on purpose: the queue starts it anyway.
    #[serde(default)]
    pub force_over_cap: bool,
    /// How many agents may review the pull request, each a part of its files (1: one
    /// agent, the whole diff). Set when it was started, at most [`MAX_AGENTS`].
    #[serde(default = "one")]
    pub agents: u32,
    /// Set when it failed because the diff takes more agents than `agents`.
    #[serde(default)]
    pub too_large: Option<TooLarge>,
    /// How many times a daemon restart interrupted it while it ran (it was queued again).
    #[serde(default)]
    pub interruptions: u32,
}

/// The queued review to start next: the most urgent, then the oldest (then by id), among
/// `queued` without those `skip` says are already being started.
pub fn next_queued(queued: &[ReviewRun], skip: impl Fn(&ReviewRun) -> bool) -> Option<&ReviewRun> {
    queued
        .iter()
        .filter(|r| r.state == ReviewState::Queued && !skip(r))
        .min_by_key(|r| (r.priority.rank(), r.queued_at, r.id))
}

impl ReviewRun {
    fn check_move(&self, to: ReviewState) -> CoreResult<()> {
        if self.state.can_move_to(to) {
            return Ok(());
        }
        Err(CoreError::InvalidTransition {
            what: format!("review `{}`", self.id),
            from: self.state.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }

    /// `Queued` → `Running`.
    pub fn start(&mut self, at: Timestamp) -> CoreResult<()> {
        self.check_move(ReviewState::Running)?;
        self.state = ReviewState::Running;
        self.started_at = Some(at);
        Ok(())
    }

    /// `Running` → `Queued`: a daemon restart interrupted it, and it runs again from the
    /// start. Counts the interruption.
    pub fn requeue(&mut self) -> CoreResult<()> {
        self.check_move(ReviewState::Queued)?;
        self.state = ReviewState::Queued;
        self.started_at = None;
        self.interruptions += 1;
        Ok(())
    }

    /// `Running` → `Drafted`. Clears any cancel reason that lost the race.
    pub fn drafted(&mut self, at: Timestamp, draft: ReviewDraft) -> CoreResult<()> {
        self.check_move(ReviewState::Drafted)?;
        self.state = ReviewState::Drafted;
        self.finished_at = Some(at);
        self.draft = Some(draft);
        self.reason = None;
        Ok(())
    }

    /// `Queued` or `Running` → `Failed`.
    pub fn fail(&mut self, at: Timestamp, reason: String) -> CoreResult<()> {
        self.check_move(ReviewState::Failed)?;
        self.state = ReviewState::Failed;
        self.finished_at = Some(at);
        self.reason = Some(reason);
        Ok(())
    }

    /// `Queued`, `Running` or `Drafted` → `Cancelled`. `None` keeps the reason recorded when
    /// the cancel was requested, defaulting to `cancelled`. A drafted run keeps its draft and
    /// `finished_at`.
    pub fn cancel(&mut self, at: Timestamp, reason: Option<String>) -> CoreResult<()> {
        self.check_move(ReviewState::Cancelled)?;
        if self.state != ReviewState::Drafted {
            self.finished_at = Some(at);
        }
        self.state = ReviewState::Cancelled;
        if reason.is_some() {
            self.reason = reason;
        }
        if self.reason.is_none() {
            self.reason = Some("cancelled".to_string());
        }
        Ok(())
    }

    /// Replaces the draft; only while `Drafted`.
    pub fn edit_draft(&mut self, draft: ReviewDraft) -> CoreResult<()> {
        if self.state != ReviewState::Drafted {
            return Err(CoreError::InvalidTransition {
                what: format!("the draft of review `{}`", self.id),
                from: self.state.as_str().to_string(),
                to: "edited".to_string(),
            });
        }
        self.draft = Some(draft);
        Ok(())
    }

    /// `Drafted` → `Posted`.
    pub fn posted(&mut self, at: Timestamp) -> CoreResult<()> {
        self.check_move(ReviewState::Posted)?;
        self.state = ReviewState::Posted;
        self.posted_at = Some(at);
        Ok(())
    }
}

/// An open pull request that requests the current user's review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRequest {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub base_ref: String,
    pub head_ref: String,
    pub head_sha: String,
    pub updated_at: Timestamp,
    pub is_draft: bool,
    /// Title of the milestone, if any.
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<crate::forge::BoardStatus>,
    /// Review requests and reviews; empty when not fetched.
    #[serde(default)]
    pub reviews: crate::forge::PrReviews,
    /// Mergeability against `base_ref`.
    #[serde(default)]
    pub mergeable: crate::forge::MergeState,
    /// Rollup of CI checks on `head_sha`; `None` when no checks or not fetched.
    #[serde(default)]
    pub ci_status: Option<crate::forge::CiStatus>,
}

/// A review as GitHub receives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostReview {
    /// The commit the comments' lines refer to.
    pub commit_id: String,
    pub event: Verdict,
    pub body: String,
    pub comments: Vec<PostComment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostComment {
    pub path: String,
    pub line: u32,
    pub side: Side,
    pub body: String,
}

impl From<&DraftComment> for PostComment {
    fn from(c: &DraftComment) -> Self {
        Self {
            path: c.path.clone(),
            line: c.line,
            side: c.side,
            body: c.body.clone(),
        }
    }
}

/// The commits `Vcs::fetch_pr` fetched, both pinned by SHA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedPr {
    pub head: String,
    pub base: String,
}

/// Largest review guide accepted, in bytes.
pub const MAX_GUIDE_BYTES: u64 = 256 * 1024;

/// A Markdown file from the project's own clone (never from a pull request) whose review
/// standards, checklists and severity conventions the agent applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewGuide {
    /// Relative to the project root, `/`-separated.
    pub path: String,
    pub content: String,
}

impl ReviewGuide {
    /// Size of the content in bytes.
    pub fn size(&self) -> u64 {
        self.content.len() as u64
    }
}

/// A review guide file found in a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuideCandidate {
    /// Relative to the project root, `/`-separated.
    pub path: String,
    pub size: u64,
}

/// What a project remembers about review guides. Nothing remembered means "ask".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideChoice {
    /// Use the guide at this path (relative to the project root) for every review.
    Always(String),
    /// Use no guide, and do not ask again.
    Never,
}

/// Which guide a review start uses for a project.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuideSelection {
    /// The project's remembered `Always` guide, if any; else none.
    #[default]
    Default,
    /// No guide.
    None,
    /// The guide at this path (relative to the project root, or absolute inside it).
    Path(String),
}

/// `text` without a leading YAML frontmatter block (`---` on the first line up to the next
/// line that is exactly `---`), and without the blank lines after it. Text without a
/// complete block is returned unchanged.
pub fn strip_frontmatter(text: &str) -> &str {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = body
        .strip_prefix("---\n")
        .or_else(|| body.strip_prefix("---\r\n"))
    else {
        return text;
    };
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        end += line.len();
        if line.trim_end_matches(['\n', '\r']) == "---" {
            return rest[end..].trim_start_matches(['\n', '\r']);
        }
    }
    text
}

/// What the review agent is given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSpec {
    /// The agent that reviews, by its name in the [catalog](crate::agents).
    #[serde(default = "default_agent")]
    pub agent: String,
    /// A detached worktree checked out at `head_rev`. Its contents are untrusted.
    pub cwd: PathBuf,
    /// A directory outside `cwd` the agent may create for files it hands the reviewer (the
    /// diff); the agent removes it when the review ends.
    pub input: PathBuf,
    /// The PR's base, e.g. `refs/vett/base/main`; review `git diff <base_rev>...<head_rev>`.
    pub base_rev: String,
    /// The head commit SHA.
    pub head_rev: String,
    pub pr_title: String,
    pub pr_url: String,
    pub effort: Effort,
    /// `None`: the agent's default model.
    pub model: Option<String>,
    /// Most inline comments the draft keeps (the most severe); the rest go in the summary.
    pub max_comments: usize,
    /// Where the agent's output stream is appended.
    pub log: PathBuf,
    /// The project's review guide, trusted (it comes from the user's own clone, never from
    /// the pull request), with its YAML frontmatter stripped.
    pub guide: Option<ReviewGuide>,
    /// The frozen persona text (frontmatter removed), trusted like `guide`; `guide` keeps
    /// its path for the one-release guide shim.
    #[serde(default)]
    pub persona: Option<String>,
    /// The frozen context files, trusted like `guide`.
    #[serde(default)]
    pub context: Vec<ReviewGuide>,
    /// How many agents may review a diff too large for one, each a part of the files.
    #[serde(default = "one")]
    pub agents: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    Drafted(ReviewDraft),
    Failed(String),
    /// Ended because `cancel` was called.
    Cancelled,
    /// The diff takes more agents than the review may use; nothing was reviewed.
    TooLarge(TooLarge),
}

/// A running review: `done` resolves when it ends; `cancel` asks it to end early.
pub struct StartedReview {
    pub cancel: Box<dyn Fn() + Send + Sync>,
    pub done: BoxFuture<'static, ReviewOutcome>,
    /// Filled with what the call cost by the time `done` resolves (when reported).
    pub usage: crate::cost::UsageSlot,
}

fn hidden_error(what: &str, c: char) -> CoreError {
    CoreError::Invalid {
        message: format!(
            "{what} contains a hidden control character (U+{:04X})",
            u32::from(c)
        ),
        hint: Some(
            "remove it: drafts may only contain visible text, newlines and tabs".to_string(),
        ),
    }
}
