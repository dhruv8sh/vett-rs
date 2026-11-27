use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::project::RepoSlug;

/// What `Vcs::discover` learns about the repository containing a path.
/// `root` is always the main checkout, even when discovered from a linked worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoInfo {
    pub root: PathBuf,
    pub repo: Option<RepoSlug>,
    pub default_branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub bare: bool,
}
