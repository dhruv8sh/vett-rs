//! Build jobs and the pure rules deciding which queued build may start.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult};
use crate::ids::{BuildJobId, ProjectId, TaskId};

const GIB: u64 = 1024 * 1024 * 1024;

/// Smaller runs first: interactive before workflow before background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildPriority {
    Interactive,
    Workflow,
    Background,
}

impl BuildPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Workflow => "workflow",
            Self::Background => "background",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Interactive, Self::Workflow, Self::Background]
            .into_iter()
            .find(|p| p.as_str() == s)
    }
}

/// Longest remote name accepted.
const MAX_REMOTE_NAME: usize = 64;

/// Checks a configured remote's name: 1 to 64 ASCII letters, digits, `-` or `_`.
pub fn validate_remote_name(name: &str) -> CoreResult<()> {
    let ok = !name.is_empty()
        && name.len() <= MAX_REMOTE_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(CoreError::Invalid {
            message: format!("`{name}` is not a valid remote name"),
            hint: Some("use 1 to 64 ASCII letters, digits, `-` or `_`".to_string()),
        })
    }
}

/// Where a build was asked to run. Written `local` or `remote:<name>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum BuildTarget {
    #[default]
    Local,
    /// A remote configured as `[remote.<host>]`.
    Remote { host: String },
}

impl BuildTarget {
    pub fn parse(s: &str) -> Option<Self> {
        if s == "local" {
            return Some(Self::Local);
        }
        let host = s.strip_prefix("remote:")?;
        validate_remote_name(host).ok()?;
        Some(Self::Remote {
            host: host.to_string(),
        })
    }

    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Local => None,
            Self::Remote { host } => Some(host),
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }
}

impl fmt::Display for BuildTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("local"),
            Self::Remote { host } => write!(f, "remote:{host}"),
        }
    }
}

impl Serialize for BuildTarget {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for BuildTarget {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::parse(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid build target `{s}`")))
    }
}

/// Checks a path to fetch from a remote build's source tree and returns it normalized
/// (without `.` parts). Refuses empty, absolute, `~`-prefixed and NUL-containing paths, and
/// any `..` part, so the result names something inside the tree. Symlinks are the fetching
/// adapter's to refuse: only it can see them.
pub fn validate_artifact_path(path: &str) -> CoreResult<PathBuf> {
    let refuse = |why: &str| CoreError::Invalid {
        message: format!("artifact path `{path}` {why}"),
        hint: Some("name a file or directory relative to the build's source tree".to_string()),
    };
    if path.contains('\0') {
        return Err(refuse("contains a NUL byte"));
    }
    if path.starts_with('~') {
        return Err(refuse("starts with `~`"));
    }
    let mut out = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir => return Err(refuse("leaves the source tree (`..`)")),
            Component::RootDir | Component::Prefix(_) => return Err(refuse("is absolute")),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(refuse("names no file"));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl BuildState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [
            Self::Queued,
            Self::Running,
            Self::Succeeded,
            Self::Failed,
            Self::Cancelled,
        ]
        .into_iter()
        .find(|state| state.as_str() == s)
    }

    pub fn is_finished(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }

    /// `Queued` → `Running`, `Cancelled` or `Failed` (could not start); `Running` → `Succeeded`,
    /// `Failed` or `Cancelled`. Finished states never move, and a state never "moves" to itself.
    pub fn can_move_to(self, to: Self) -> bool {
        match self {
            Self::Queued => matches!(to, Self::Running | Self::Cancelled | Self::Failed),
            Self::Running => matches!(to, Self::Succeeded | Self::Failed | Self::Cancelled),
            Self::Succeeded | Self::Failed | Self::Cancelled => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildJob {
    pub id: BuildJobId,
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    /// Run with `sh -c`.
    pub command: String,
    pub cwd: PathBuf,
    pub priority: BuildPriority,
    pub state: BuildState,
    /// Login of the human, or `agent:<session>`.
    pub requested_by: String,
    pub queued_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub exit_code: Option<i32>,
    /// Why it was cancelled, or why it could not run.
    pub reason: Option<String>,
    /// Combined stdout and stderr.
    pub log: PathBuf,
    /// Where it was asked to run. Set when queued and never changed.
    #[serde(default)]
    pub target: BuildTarget,
    /// A remote build's staged source tree, as its runner named it once started. Artifacts
    /// are fetched from here.
    #[serde(default)]
    pub remote_source: Option<String>,
    /// Set when a remote build could not start there and ran locally instead: why.
    #[serde(default)]
    pub fallback: Option<String>,
}

impl BuildJob {
    /// Where it ran (or will run): local when a remote build fell back.
    pub fn ran_on(&self) -> BuildTarget {
        if self.fallback.is_some() {
            BuildTarget::Local
        } else {
            self.target.clone()
        }
    }

    fn check_move(&self, to: BuildState) -> CoreResult<()> {
        if self.state.can_move_to(to) {
            return Ok(());
        }
        Err(CoreError::InvalidTransition {
            what: format!("build `{}`", self.id),
            from: self.state.as_str().to_string(),
            to: to.as_str().to_string(),
        })
    }

    /// `Queued` → `Running`.
    pub fn start(&mut self, at: Timestamp) -> CoreResult<()> {
        self.check_move(BuildState::Running)?;
        self.state = BuildState::Running;
        self.started_at = Some(at);
        Ok(())
    }

    /// `Running` → `Succeeded` (exit 0), `Failed` (other exit, signal or error) or `Cancelled`.
    ///
    /// `Cancelled` keeps the reason recorded when the cancel was requested (default
    /// `cancelled`); every other outcome replaces it, so a cancel request that lost the race
    /// against a normal exit leaves no stale reason.
    pub fn finish(&mut self, at: Timestamp, outcome: &BuildOutcome) -> CoreResult<()> {
        let (to, exit_code, reason) = match outcome {
            BuildOutcome::Exited(0) => (BuildState::Succeeded, Some(0), None),
            BuildOutcome::Exited(code) => (BuildState::Failed, Some(*code), None),
            BuildOutcome::Signalled(sig) => (
                BuildState::Failed,
                None,
                Some(format!("killed by signal {sig}")),
            ),
            BuildOutcome::Cancelled => (
                BuildState::Cancelled,
                None,
                Some(
                    self.reason
                        .clone()
                        .unwrap_or_else(|| "cancelled".to_string()),
                ),
            ),
            BuildOutcome::Error(message) => (BuildState::Failed, None, Some(message.clone())),
        };
        self.check_move(to)?;
        self.state = to;
        self.finished_at = Some(at);
        self.exit_code = exit_code;
        self.reason = reason;
        Ok(())
    }

    /// `Queued` or `Running` → `Failed`, because the build could not run.
    pub fn fail(&mut self, at: Timestamp, reason: String) -> CoreResult<()> {
        self.check_move(BuildState::Failed)?;
        self.state = BuildState::Failed;
        self.finished_at = Some(at);
        self.reason = Some(reason);
        Ok(())
    }

    /// `Queued` or `Running` → `Cancelled`.
    pub fn cancel(&mut self, at: Timestamp, reason: Option<String>) -> CoreResult<()> {
        self.check_move(BuildState::Cancelled)?;
        self.state = BuildState::Cancelled;
        self.finished_at = Some(at);
        if reason.is_some() {
            self.reason = reason;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildOutcome {
    Exited(i32),
    /// Killed by a signal vett did not send.
    Signalled(i32),
    /// Ended because `cancel` was called.
    Cancelled,
    /// The process could not be waited for.
    Error(String),
}

/// A running build: `done` resolves when it ends; `cancel` asks it to end early.
pub struct StartedBuild {
    pub cancel: Box<dyn Fn() + Send + Sync>,
    pub done: BoxFuture<'static, BuildOutcome>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuildLimits {
    pub max_concurrent: usize,
    /// New builds wait while the 1-minute load average exceeds this times the CPU count.
    pub max_load_factor: f64,
    /// New builds wait while less memory than this (bytes) is available.
    pub min_free_mem: u64,
}

impl BuildLimits {
    pub fn for_cpus(cpus: usize) -> Self {
        Self {
            max_concurrent: (cpus / 8).max(1),
            max_load_factor: 0.8,
            min_free_mem: 2 * GIB,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadSnapshot {
    pub cpus: usize,
    pub load1: f64,
    /// Available memory in bytes.
    pub free_mem: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Start(BuildJobId),
    /// Something is queued but must wait; the reason is shown to users.
    Wait(String),
    Idle,
}

fn queue_key(job: &BuildJob) -> (BuildPriority, Timestamp, BuildJobId) {
    (job.priority, job.queued_at, job.id)
}

/// Priority first, then `queued_at`, then id.
pub fn queue_order(jobs: &mut [BuildJob]) {
    jobs.sort_by_key(queue_key);
}

/// Which queued build may start now. The load and memory guards only hold builds back while
/// another build runs: with nothing running the load is not vett's, and waiting would never end.
#[allow(clippy::cast_precision_loss)] // CPU counts and byte counts are far below 2^52.
pub fn next_admission(
    queued: &[BuildJob],
    running: usize,
    limits: &BuildLimits,
    load: &LoadSnapshot,
) -> Admission {
    let Some(head) = queued.iter().min_by_key(|j| queue_key(j)) else {
        return Admission::Idle;
    };
    if running >= limits.max_concurrent {
        return Admission::Wait(format!(
            "all {} build slots are busy",
            limits.max_concurrent
        ));
    }
    if running > 0 {
        let ceiling = limits.max_load_factor * load.cpus as f64;
        if load.load1 > ceiling {
            return Admission::Wait(format!(
                "system load {:.1} is above {ceiling:.1} ({} x {} CPUs)",
                load.load1, limits.max_load_factor, load.cpus
            ));
        }
        if load.free_mem < limits.min_free_mem {
            return Admission::Wait(format!(
                "only {:.1} GiB of memory free, need {:.1} GiB",
                load.free_mem as f64 / GIB as f64,
                limits.min_free_mem as f64 / GIB as f64
            ));
        }
    }
    Admission::Start(head.id)
}
