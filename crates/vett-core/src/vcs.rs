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
    /// The commit at its tip.
    pub head: String,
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

/// Offline git status of a worktree's branch/HEAD relative to remotes and the project's
/// default branch.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorktreeGitStatus {
    /// Whether the repository has any configured remotes or remote-tracking refs.
    pub has_remotes: bool,
    /// Commits on `HEAD` not reachable from any local remote-tracking ref (`refs/remotes/*`).
    /// Always `0` when `has_remotes` is `false`.
    pub unpushed: u64,
    /// Whether `HEAD`'s work is already in the offline default branch
    /// (`refs/remotes/origin/<default>` if present, else `refs/heads/<default>`):
    /// via ancestry (if committed after `since` or via a merge commit), patch-id
    /// equivalence (`git cherry`), or squash-merge tree equivalence (`git merge-tree`).
    pub merged_into_default: bool,
}
