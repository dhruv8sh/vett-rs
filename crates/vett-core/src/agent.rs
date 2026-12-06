//! Live agent (Claude Code) sessions found on the machine.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

/// A running Claude Code session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProcess {
    pub pid: u32,
    pub parent: Option<u32>,
    pub started: Timestamp,
    /// Working directory of the process, as the OS reports it.
    pub cwd: PathBuf,
    /// The task slug from the `VETT_TASK` environment variable, when vett launched it.
    pub vett_task: Option<String>,
}
