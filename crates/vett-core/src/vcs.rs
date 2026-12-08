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

/// A local branch and how far it is from being safe to delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalBranch {
    pub name: String,
    /// Commits on it that no remote-tracking branch has (as last fetched).
    pub unpushed: u64,
    /// Commits on it that the default branch does not have.
    pub ahead: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub bare: bool,
}
