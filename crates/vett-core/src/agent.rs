//! Live agent and launcher sessions found on the machine.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Timestamp;

fn default_launcher() -> String {
    "claude".to_string()
}

/// A running interactive agent/IDE session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProcess {
    pub pid: u32,
    pub parent: Option<u32>,
    pub started: Timestamp,
    /// Working directory (or mapped workspace path) of the process.
    pub cwd: PathBuf,
    /// The task slug from the `VETT_TASK` environment variable, when vett launched it.
    pub vett_task: Option<String>,
    /// Which launcher/agent owns this session (e.g. `claude`, `codex`, `vscode-claude`,
    /// `vscode-codex`, or a custom launcher name).
    #[serde(default = "default_launcher")]
    pub launcher: String,
    /// Optional short status string reported by the detector/launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}
