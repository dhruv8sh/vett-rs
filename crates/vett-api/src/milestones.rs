//! Managing milestones (`/v1/forge/milestones/...`). Every request names one registered
//! repository (`repo`, `owner/name`); a milestone is named by its title, else its number
//! (`7` or `#7`).

use serde::{Deserialize, Serialize};

use crate::{ForgeItemDto, MilestoneDto};

/// Body of `POST /v1/forge/milestones/create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CreateMilestoneReq {
    pub repo: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// RFC 3339.
    #[serde(default)]
    pub due_on: Option<String>,
}

/// Body of `POST /v1/forge/milestones/edit`: only the given fields change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct EditMilestoneReq {
    pub repo: String,
    pub milestone: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    /// RFC 3339.
    #[serde(default)]
    pub due_on: Option<String>,
    /// Removes the due date (not with `due_on`).
    #[serde(default)]
    pub clear_due: bool,
}

/// Query of `GET /v1/forge/milestones/show`, and body of `POST .../reopen` and
/// `POST .../delete`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MilestoneRefReq {
    pub repo: String,
    pub milestone: String,
}

/// Body of `POST /v1/forge/milestones/close`. With open items it is refused (409) unless
/// `roll_to` moves them first or `force` leaves them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CloseMilestoneReq {
    pub repo: String,
    pub milestone: String,
    #[serde(default)]
    pub roll_to: Option<String>,
    #[serde(default)]
    pub force: bool,
}

/// Body of `POST /v1/forge/milestones/roll`: moves the open issues and pull requests of
/// `from` to the open milestone `to` (only those numbered in `only`, when given).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RollMilestoneReq {
    pub repo: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub only: Option<Vec<u64>>,
    /// Lists what would move, moving nothing.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum BumpDto {
    Major,
    #[default]
    Minor,
    Patch,
}

/// Query of `GET /v1/forge/milestones/next`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct NextMilestoneParams {
    pub repo: String,
    #[serde(default)]
    pub bump: BumpDto,
}

/// Response of `GET /v1/forge/milestones/next`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct NextMilestoneDto {
    pub repo: String,
    /// `vX.Y.Z`.
    pub version: String,
}

/// Response of `GET /v1/forge/milestones/show`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MilestoneDetailDto {
    pub milestone: MilestoneDto,
    /// Open issues and pull requests, issues first, then by number.
    pub open_items: Vec<ForgeItemDto>,
    /// How many open items are labelled P0 or P1.
    pub open_high_priority: usize,
}

/// Response of `POST /v1/forge/milestones/roll`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MilestoneRollDto {
    pub from: MilestoneDto,
    pub to: MilestoneDto,
    /// The items moved (or, for a dry run, that would move).
    pub items: Vec<ForgeItemDto>,
    /// `false` for a dry run.
    pub applied: bool,
}

/// Response of `POST /v1/forge/milestones/close`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ClosedMilestoneDto {
    pub milestone: MilestoneDto,
    /// The items `roll_to` moved.
    pub rolled: Option<MilestoneRollDto>,
}

/// Body of `POST /v1/forge/milestones/notes`: an agent drafts release notes from the
/// milestone's closed issues and merged pull requests. Changes nothing on the forge.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReleaseNotesReq {
    pub repo: String,
    pub milestone: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Runs the agent even past the daily cost cap.
    #[serde(default)]
    pub force_over_cap: bool,
}

/// Response of `POST /v1/forge/milestones/notes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReleaseNotesDto {
    pub repo: String,
    /// The milestone's title.
    pub milestone: String,
    /// The project the milestone's repository belongs to (its id).
    pub project_id: String,
    pub title: String,
    pub body: String,
    /// The closed issues and merged pull requests the notes were written from.
    pub issues: Vec<u64>,
    pub pull_requests: Vec<u64>,
    /// The draft release made from the notes (`vett milestone notes --release`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ReleaseDto>,
}

/// Request of `POST /v1/forge/milestones/release`: create a *draft* release of the
/// milestone (tagged with its title) with these notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DraftReleaseReq {
    pub repo: String,
    pub milestone: String,
    /// The release's name (default: the milestone's title).
    #[serde(default)]
    pub name: String,
    pub body: String,
}

/// Response of `POST /v1/forge/milestones/release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReleaseDto {
    pub tag: String,
    pub url: String,
    pub draft: bool,
}
