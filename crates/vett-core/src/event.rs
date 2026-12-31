use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "daemon.started")]
    DaemonStarted,
    #[serde(rename = "project.registered")]
    ProjectRegistered,
    #[serde(rename = "project.removed")]
    ProjectRemoved,
    /// A focus group was saved, renamed or deleted.
    #[serde(rename = "focus_groups.changed")]
    FocusGroupsChanged,
    #[serde(rename = "task.created")]
    TaskCreated,
    #[serde(rename = "task.updated")]
    TaskUpdated,
    #[serde(rename = "task.deleted")]
    TaskDeleted,
    /// A Claude Code session was launched for a task (from the CLI or TUI).
    #[serde(rename = "task.launched")]
    TaskLaunched,
    #[serde(rename = "worktree.created")]
    WorktreeCreated,
    #[serde(rename = "worktree.removed")]
    WorktreeRemoved,
    /// A worktree is clean, pushed/up-to-date, merged/done, and idle (ready to remove).
    #[serde(rename = "worktree.removable")]
    WorktreeRemovable,
    #[serde(rename = "build.queued")]
    BuildQueued,
    #[serde(rename = "build.started")]
    BuildStarted,
    #[serde(rename = "build.succeeded")]
    BuildSucceeded,
    #[serde(rename = "build.failed")]
    BuildFailed,
    #[serde(rename = "build.cancelled")]
    BuildCancelled,
    #[serde(rename = "review.queued")]
    ReviewQueued,
    #[serde(rename = "review.started")]
    ReviewStarted,
    #[serde(rename = "review.drafted")]
    ReviewDrafted,
    #[serde(rename = "review.failed")]
    ReviewFailed,
    #[serde(rename = "review.cancelled")]
    ReviewCancelled,
    #[serde(rename = "review.posted")]
    ReviewPosted,
    #[serde(rename = "review.edited")]
    ReviewEdited,
    /// An ended review run was removed from the list.
    #[serde(rename = "review.deleted")]
    ReviewDeleted,
    /// An issue's or pull request's milestone or labels were changed.
    #[serde(rename = "forge.item_updated")]
    ForgeItemUpdated,
    /// vett opened a pull request for a task's branch.
    #[serde(rename = "pr.created")]
    PrCreated,
    /// vett merged a pull request.
    #[serde(rename = "pr.merged")]
    PrMerged,
    /// vett created an issue.
    #[serde(rename = "issue.created")]
    IssueCreated,
    /// The daemon started or stopped keeping the machine awake.
    #[serde(rename = "power.keep_awake")]
    KeepAwakeChanged,
    /// The daemon's poller found a new pull request awaiting your review.
    #[serde(rename = "review.requested")]
    ReviewRequested,
    /// Today's agent cost reached 80% of `cost.daily_cap_usd`, or all of it (once a day each).
    #[serde(rename = "cost.cap")]
    CostCap,
    /// A newer vett release is out (once per release).
    #[serde(rename = "vett.update_available")]
    UpdateAvailable,
    /// vett was updated (or rolled back) to another version.
    #[serde(rename = "vett.updated")]
    Updated,
    /// A task's run through a workflow changed; the payload is `{"run": id}`.
    #[serde(rename = "workflow.run_changed")]
    WorkflowRunChanged,
    /// A run through a workflow came to where a person should know: it waits for them, failed
    /// or is done.
    #[serde(rename = "workflow.run_settled")]
    WorkflowRunSettled,
}

impl EventKind {
    pub const ALL: [EventKind; 35] = [
        Self::DaemonStarted,
        Self::ProjectRegistered,
        Self::ProjectRemoved,
        Self::FocusGroupsChanged,
        Self::TaskCreated,
        Self::TaskUpdated,
        Self::TaskDeleted,
        Self::TaskLaunched,
        Self::WorktreeCreated,
        Self::WorktreeRemoved,
        Self::WorktreeRemovable,
        Self::BuildQueued,
        Self::BuildStarted,
        Self::BuildSucceeded,
        Self::BuildFailed,
        Self::BuildCancelled,
        Self::ReviewQueued,
        Self::ReviewStarted,
        Self::ReviewDrafted,
        Self::ReviewFailed,
        Self::ReviewCancelled,
        Self::ReviewPosted,
        Self::ReviewEdited,
        Self::ReviewDeleted,
        Self::ForgeItemUpdated,
        Self::PrCreated,
        Self::PrMerged,
        Self::IssueCreated,
        Self::KeepAwakeChanged,
        Self::ReviewRequested,
        Self::CostCap,
        Self::UpdateAvailable,
        Self::Updated,
        Self::WorkflowRunChanged,
        Self::WorkflowRunSettled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DaemonStarted => "daemon.started",
            Self::ProjectRegistered => "project.registered",
            Self::ProjectRemoved => "project.removed",
            Self::FocusGroupsChanged => "focus_groups.changed",
            Self::TaskCreated => "task.created",
            Self::TaskUpdated => "task.updated",
            Self::TaskDeleted => "task.deleted",
            Self::TaskLaunched => "task.launched",
            Self::WorktreeCreated => "worktree.created",
            Self::WorktreeRemoved => "worktree.removed",
            Self::WorktreeRemovable => "worktree.removable",
            Self::BuildQueued => "build.queued",
            Self::BuildStarted => "build.started",
            Self::BuildSucceeded => "build.succeeded",
            Self::BuildFailed => "build.failed",
            Self::BuildCancelled => "build.cancelled",
            Self::ReviewQueued => "review.queued",
            Self::ReviewStarted => "review.started",
            Self::ReviewDrafted => "review.drafted",
            Self::ReviewFailed => "review.failed",
            Self::ReviewCancelled => "review.cancelled",
            Self::ReviewPosted => "review.posted",
            Self::ReviewEdited => "review.edited",
            Self::ReviewDeleted => "review.deleted",
            Self::ForgeItemUpdated => "forge.item_updated",
            Self::PrCreated => "pr.created",
            Self::PrMerged => "pr.merged",
            Self::IssueCreated => "issue.created",
            Self::KeepAwakeChanged => "power.keep_awake",
            Self::ReviewRequested => "review.requested",
            Self::CostCap => "cost.cap",
            Self::UpdateAvailable => "vett.update_available",
            Self::Updated => "vett.updated",
            Self::WorkflowRunChanged => "workflow.run_changed",
            Self::WorkflowRunSettled => "workflow.run_settled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// An event before the store has assigned its sequence number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}

/// A persisted event. `seq` increases strictly in append order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at: Timestamp,
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}
