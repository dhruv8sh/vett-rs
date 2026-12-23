//! GitHub Actions (`/v1/forge/ci/...`). Names, titles and logs come without escape sequences
//! and hidden characters.

use serde::{Deserialize, Serialize};

use crate::ScopeParam;

fn default_runs() -> u32 {
    20
}

/// Query of `GET /v1/forge/ci/runs`. The repositories asked are chosen as in
/// [`crate::ForgeMetaParams`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRunsParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Comma-separated project selectors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
    /// Runs of each repository: 1 to 100.
    #[serde(default = "default_runs")]
    pub limit: u32,
    /// Asks GitHub even when the runs were read a moment ago.
    #[serde(default)]
    pub refresh: bool,
}

impl Default for CiRunsParams {
    fn default() -> Self {
        Self {
            scope: ScopeParam::default(),
            cwd: None,
            project: None,
            repo: None,
            projects: None,
            limit: default_runs(),
            refresh: false,
        }
    }
}

/// Item of `GET /v1/forge/ci/runs`: a workflow run as of its latest attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowRunDto {
    pub repo: String,
    pub id: u64,
    /// The workflow's name.
    pub workflow: String,
    pub title: String,
    pub branch: Option<String>,
    /// What started it: `push`, `pull_request`, `schedule`, ...
    pub event: String,
    pub head_sha: String,
    /// GitHub's word: `queued`, `in_progress`, `completed`, `waiting`, ...
    pub status: String,
    /// GitHub's word once completed: `success`, `failure`, `cancelled`, `timed_out`, ...
    pub conclusion: Option<String>,
    /// It failed, timed out or could not start.
    pub failed: bool,
    pub attempt: u32,
    /// The open pull request of this repository that it ran for.
    pub pr: Option<u64>,
    pub url: String,
    pub created_at: String,
    /// When the latest attempt started.
    pub started_at: String,
    pub updated_at: String,
    /// How long the latest attempt took; `null` until it completes.
    pub duration_ms: Option<u64>,
}

/// Query of `GET /v1/forge/ci/jobs`: run `run` of `repo` (`owner/name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobsParams {
    pub repo: String,
    pub run: u64,
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiStepDto {
    pub number: u32,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub failed: bool,
}

/// A job; `status` and `conclusion` are as in [`WorkflowRunDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobDto {
    pub id: u64,
    pub name: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub failed: bool,
    pub duration_ms: Option<u64>,
    pub url: String,
    pub steps: Vec<CiStepDto>,
}

/// Response of `GET /v1/forge/ci/jobs`: the jobs of the run's latest attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiJobsDto {
    pub items: Vec<CiJobDto>,
}

/// Query of `GET /v1/forge/ci/log`: finished job `job` of `repo` (`owner/name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiLogParams {
    pub repo: String,
    pub job: u64,
    /// Bytes: default 16 KiB, at most 64 KiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// The end of a job's log: whole lines without the runner's timestamps, up to the last error
/// the runner reported when there is one (the job's cleanup follows it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiLogDto {
    pub text: String,
    /// Earlier lines were left out.
    pub truncated: bool,
}

/// Body, and response, of `POST /v1/forge/ci/rerun`: runs the failed jobs of run `run` of
/// `repo` again, with the jobs that depend on them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiRerunReq {
    pub repo: String,
    pub run: u64,
}
