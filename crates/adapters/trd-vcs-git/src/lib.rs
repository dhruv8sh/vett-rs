//! `Vcs` implemented by shelling out to the git CLI.

pub mod parse;

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::ports::Vcs;
use trd_core::vcs::{RepoInfo, WorktreeEntry};
use trd_proc::{Cmd, ProcOutput};

const MISSING_HINT: &str = "install git from https://git-scm.com/downloads";

/// Variables that make git operate on a repository other than the one `-C` points at. The
/// daemon may have inherited them from a git hook, `git rebase -x` and the like, so they are
/// removed from every git invocation.
pub const GIT_REPO_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

pub struct GitVcs {
    bin: PathBuf,
}

impl GitVcs {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self { bin: bin.into() }
    }

    async fn git(&self, dir: &Path, args: &[&str]) -> Result<ProcOutput, PortError> {
        GIT_REPO_ENV
            .iter()
            .fold(Cmd::new(&self.bin), |cmd, key| cmd.env_remove(key))
            .arg("-C")
            .arg(dir)
            .args(args)
            .timeout(Duration::from_secs(15))
            .missing_hint(MISSING_HINT)
            .output()
            .await
    }

    async fn default_branch(&self, root: &Path) -> Result<String, PortError> {
        let origin_head = self
            .git(
                root,
                &[
                    "symbolic-ref",
                    "--quiet",
                    "--short",
                    "refs/remotes/origin/HEAD",
                ],
            )
            .await?;
        if origin_head.success() {
            let name = origin_head.stdout.trim();
            return Ok(name.strip_prefix("origin/").unwrap_or(name).to_string());
        }
        let head = self
            .git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await?;
        let name = head.stdout.trim();
        if head.success() && !name.is_empty() && name != "HEAD" {
            Ok(name.to_string())
        } else {
            Ok("main".to_string())
        }
    }
}

#[async_trait]
impl Vcs for GitVcs {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError> {
        let out = self
            .git(
                path,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .await?;
        if !out.success() {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("{} is not inside a git repository", path.display()),
            )
            .with_hint("run trd from inside a git checkout, or pass the path of one"));
        }
        let common = PathBuf::from(out.stdout.trim());
        let root = match (common.file_name(), common.parent()) {
            (Some(name), Some(parent)) if name == ".git" => parent.to_path_buf(),
            _ => {
                return Err(PortError::new(
                    PortErrorKind::Invalid,
                    format!(
                        "{} is a bare repository, which trd does not support",
                        path.display()
                    ),
                ));
            }
        };
        let remote = self.git(&root, &["remote", "get-url", "origin"]).await?;
        let repo = if remote.success() {
            parse::parse_github_remote(remote.stdout.trim())
        } else {
            None
        };
        let default_branch = self.default_branch(&root).await?;
        Ok(RepoInfo {
            root,
            repo,
            default_branch,
        })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        let out = self.git(root, &["worktree", "list", "--porcelain"]).await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git worktree list failed in {}: {}",
                root.display(),
                out.stderr.trim()
            )));
        }
        Ok(parse::parse_worktree_porcelain(&out.stdout))
    }
}
