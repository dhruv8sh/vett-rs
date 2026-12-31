//! `Vcs` implemented by shelling out to the git CLI.

pub mod parse;
mod releases;

pub use releases::{GitReleases, parse_ls_remote_tags};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use vett_core::authoring::{self, Comparison, MAX_COMMITS, RepoFile};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::ids::ReviewId;
use vett_core::ports::Vcs;
use vett_core::project::RepoSlug;
use vett_core::review::FetchedPr;
use vett_core::vcs::{LocalBranch, RepoInfo, WorktreeEntry, WorktreeGitStatus};
use vett_proc::{Cmd, ProcOutput};

/// Fetching talks to the network.
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// Checking out a large repository for a review can take a while.
const CHECKOUT_TIMEOUT: Duration = Duration::from_secs(300);
/// Diffing a large branch can take a while.
const DIFF_TIMEOUT: Duration = Duration::from_secs(60);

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
    status_cache: std::sync::Mutex<StatusCache>,
}

impl GitVcs {
    pub fn new(bin: impl Into<PathBuf>) -> Self {
        Self {
            bin: bin.into(),
            status_cache: std::sync::Mutex::default(),
        }
    }

    /// `git rev-list --count <args>` in `root`.
    async fn count(&self, root: &Path, args: &[&str]) -> Result<u64, PortError> {
        let mut full = vec!["rev-list", "--count"];
        full.extend_from_slice(args);
        let out = self.git(root, &full).await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git rev-list failed in {}: {}",
                root.display(),
                out.stderr.trim()
            )));
        }
        out.stdout.trim().parse().map_err(|_| {
            PortError::internal(format!(
                "git rev-list printed no count in {}: {}",
                root.display(),
                out.stdout.trim()
            ))
        })
    }

    /// Whether `rev` names a commit in the repository at `root`.
    async fn resolves(&self, root: &Path, rev: &str) -> Result<bool, PortError> {
        let commit = format!("{rev}^{{commit}}");
        Ok(self
            .git(root, &["rev-parse", "--verify", "--quiet", &commit])
            .await?
            .success())
    }

    async fn git(&self, dir: &Path, args: &[&str]) -> Result<ProcOutput, PortError> {
        self.git_timeout(dir, args, Duration::from_secs(15)).await
    }

    async fn git_timeout(
        &self,
        dir: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<ProcOutput, PortError> {
        self.git_env(dir, args, timeout, &[]).await
    }

    async fn git_env(
        &self,
        dir: &Path,
        args: &[&str],
        timeout: Duration,
        env: &[(&str, &str)],
    ) -> Result<ProcOutput, PortError> {
        let mut cmd = GIT_REPO_ENV
            .iter()
            .fold(Cmd::new(&self.bin), Cmd::env_remove)
            // Messages such as "is dirty" are matched in English.
            .env("LC_ALL", "C")
            .env("LANG", "C")
            // A daemon must never wait for a password or passphrase.
            .env("GIT_TERMINAL_PROMPT", "0");
        if std::env::var_os("GIT_SSH_COMMAND").is_none() && std::env::var_os("GIT_SSH").is_none() {
            cmd = cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
        }
        for (k, v) in env {
            cmd = cmd.env(k, v);
        }
        cmd.arg("-C")
            .arg(dir)
            .args(args)
            .timeout(timeout)
            .missing_hint(MISSING_HINT)
            .output()
            .await
    }

    /// The remote whose URL names `repo` (`origin` first), else `origin`.
    async fn remote_for(&self, root: &Path, repo: &RepoSlug) -> Result<String, PortError> {
        Ok(self
            .github_remotes(root)
            .await?
            .into_iter()
            .find(|(_, r)| {
                r.owner.eq_ignore_ascii_case(&repo.owner) && r.name.eq_ignore_ascii_case(&repo.name)
            })
            .map_or_else(|| "origin".to_string(), |(name, _)| name))
    }

    /// Each remote that names a GitHub repository, with that repository, `origin` first.
    async fn github_remotes(&self, root: &Path) -> Result<Vec<(String, RepoSlug)>, PortError> {
        let list = self.git(root, &["remote"]).await?;
        let mut names: Vec<&str> = list.stdout.lines().map(str::trim).collect();
        names.retain(|n| !n.is_empty());
        names.sort_by_key(|n| *n != "origin");
        let mut found = Vec::new();
        for name in names {
            // The configured URL first: `get-url` applies `insteadOf` rewrites, which may
            // point at a mirror or a local path.
            let key = format!("remote.{name}.url");
            let configured = self.git(root, &["config", "--get", &key]).await?;
            let rewritten = self.git(root, &["remote", "get-url", name]).await?;
            for out in [configured, rewritten] {
                if !out.success() {
                    continue;
                }
                if let Some(repo) = self.github_repo(out.stdout.trim()).await {
                    found.push((name.to_string(), repo));
                    break;
                }
            }
        }
        Ok(found)
    }

    /// The GitHub repository `url` names, following an SSH host alias (`git@github-work:o/r`)
    /// to the host it resolves to.
    async fn github_repo(&self, url: &str) -> Option<RepoSlug> {
        let addr = parse::split_remote(url)?;
        if !parse::is_github_host(&addr.host) {
            if !addr.ssh {
                return None;
            }
            let out = Cmd::new("ssh")
                .args(["-G", addr.host.as_str()])
                .timeout(Duration::from_secs(5))
                .output()
                .await
                .ok()?;
            if !out.success()
                || !parse::ssh_hostname(&out.stdout).is_some_and(parse::is_github_host)
            {
                return None;
            }
        }
        parse::slug_from_path(&addr.path)
    }

    /// `branch` as a full ref: the remote-tracking branch of the remote that names `repo`
    /// when it exists, else the local branch; `None` when neither does.
    async fn tracking_or_local(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
    ) -> Result<Option<String>, PortError> {
        check_branch_name(self, root, branch).await?;
        let remote = self.remote_for(root, repo).await?;
        let tracking = format!("refs/remotes/{remote}/{branch}");
        if self.resolves(root, &tracking).await? {
            return Ok(Some(tracking));
        }
        let local = format!("refs/heads/{branch}");
        if self.resolves(root, &local).await? {
            return Ok(Some(local));
        }
        Ok(None)
    }

    /// Runs git and returns its stdout, or an `Internal` error naming `what`.
    async fn stdout(
        &self,
        root: &Path,
        args: &[&str],
        timeout: Duration,
        what: &str,
    ) -> Result<String, PortError> {
        let out = self.git_timeout(root, args, timeout).await?;
        if out.success() {
            Ok(out.stdout)
        } else {
            Err(PortError::internal(format!(
                "{what} failed: {}",
                out.stderr.trim()
            )))
        }
    }

    async fn resolve_commit(&self, root: &Path, name: &str) -> Result<String, PortError> {
        let spec = format!("{name}^{{commit}}");
        let out = self.git(root, &["rev-parse", "--verify", &spec]).await?;
        if out.success() {
            Ok(out.stdout.trim().to_string())
        } else {
            Err(PortError::internal(format!(
                "git rev-parse {name} failed: {}",
                out.stderr.trim()
            )))
        }
    }

    /// When a worktree directory sits inside `root` (e.g. `worktree.dir = ".worktrees"`),
    /// record it in `info/exclude` if not already ignored so the main checkout does not report
    /// `?? <dir>/` as dirty.
    async fn exclude_internal_worktree_dir(
        &self,
        root: &Path,
        parent: &Path,
    ) -> Result<(), PortError> {
        let root_canon = canonical_or_self(root);
        let parent_canon = canonical_or_self(parent);
        let Ok(rel) = parent_canon.strip_prefix(&root_canon) else {
            return Ok(());
        };
        if rel.as_os_str().is_empty() {
            return Ok(());
        }
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let rel_slash = format!("{rel_str}/");
        if self
            .git(root, &["check-ignore", "-q", &rel_slash])
            .await?
            .success()
        {
            return Ok(());
        }
        let out = self
            .git(root, &["rev-parse", "--git-path", "info/exclude"])
            .await?;
        if !out.success() {
            return Ok(());
        }
        let rel_exclude = PathBuf::from(out.stdout.trim());
        let exclude_path = if rel_exclude.is_absolute() {
            rel_exclude
        } else {
            root.join(rel_exclude)
        };
        if let Some(dir) = exclude_path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", dir.display()))
            })?;
        }
        let mut content = match std::fs::read_to_string(&exclude_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                return Err(PortError::internal(format!(
                    "cannot read {}: {e}",
                    exclude_path.display()
                )));
            }
        };
        let entry = format!("/{rel_str}/");
        if !content
            .lines()
            .any(|l| matches!(l.trim(), l if l == entry || l == rel_str || l == rel_slash))
        {
            if !content.is_empty() && !content.ends_with('\n') {
                content.push('\n');
            }
            content.push_str(&entry);
            content.push('\n');
            std::fs::write(&exclude_path, content).map_err(|e| {
                PortError::internal(format!("cannot write {}: {e}", exclude_path.display()))
            })?;
        }
        Ok(())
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
        // `symbolic-ref HEAD` also works on an unborn branch in a freshly `git init`'d repo.
        let sym_head = self
            .git(root, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .await?;
        let sym_name = sym_head.stdout.trim();
        if sym_head.success() && !sym_name.is_empty() {
            return Ok(sym_name.to_string());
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

    async fn fetch_pr_specs(
        &self,
        root: &Path,
        repo: &RepoSlug,
        number: u64,
        specs: &[&str],
    ) -> Result<(), PortError> {
        let remote = self.remote_for(root, repo).await?;
        let mut args = vec!["fetch", "--quiet", "--no-tags", remote.as_str()];
        args.extend_from_slice(specs);
        let out = self.git_timeout(root, &args, FETCH_TIMEOUT).await?;
        if out.success() {
            return Ok(());
        }
        let stderr = out.stderr.trim();
        let kind = if stderr.contains("couldn't find remote ref") {
            PortErrorKind::NotFound
        } else if stderr.contains("Could not resolve host")
            || stderr.contains("unable to access")
            || stderr.contains("Connection")
        {
            PortErrorKind::Unavailable
        } else {
            PortErrorKind::Internal
        };
        Err(PortError::new(
            kind,
            format!("git fetch of pull request #{number} failed: {stderr}"),
        ))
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
            .with_hint("run vett from inside a git checkout, or pass the path of one"));
        }
        let common = PathBuf::from(out.stdout.trim());
        let root = match (common.file_name(), common.parent()) {
            (Some(name), Some(parent)) if name == ".git" => parent.to_path_buf(),
            _ => {
                return Err(PortError::new(
                    PortErrorKind::Invalid,
                    format!(
                        "{} is a bare repository, which vett does not support",
                        path.display()
                    ),
                ));
            }
        };
        // origin's repository; without one, the repository the other remotes agree on.
        let remotes = self.github_remotes(&root).await?;
        let origin = remotes.iter().position(|(name, _)| name == "origin");
        let mut repos = remotes.into_iter().map(|(_, r)| r);
        let repo = if let Some(i) = origin {
            repos.nth(i)
        } else {
            let first = repos.next();
            first.filter(|f| {
                repos.all(|r| {
                    r.owner.eq_ignore_ascii_case(&f.owner) && r.name.eq_ignore_ascii_case(&f.name)
                })
            })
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

    async fn is_dirty(&self, path: &Path) -> Result<bool, PortError> {
        let out = self.git(path, &["status", "--porcelain"]).await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git status failed in {}: {}",
                path.display(),
                out.stderr.trim()
            )));
        }
        Ok(!out.stdout.trim().is_empty())
    }

    async fn unreferenced_commits(&self, root: &Path, rev: &str) -> Result<u64, PortError> {
        if rev.starts_with('-') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("revision `{rev}` cannot start with `-`"),
            ));
        }
        self.count(
            root,
            &[
                rev,
                "--not",
                "--branches",
                "--tags",
                "--remotes",
                "--glob=refs/vett/*",
            ],
        )
        .await
    }

    async fn commits_past(&self, path: &Path, rev: &str) -> Result<u64, PortError> {
        if !rev.starts_with("refs/vett/") {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("refuse to count past `{rev}`"),
            ));
        }
        let verify = format!("{rev}^{{commit}}");
        if !self
            .git(path, &["rev-parse", "--verify", "--quiet", &verify])
            .await?
            .success()
        {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("{rev} does not exist"),
            ));
        }
        self.count(path, &["HEAD", "--not", rev, "--remotes"]).await
    }

    async fn unpushed_commits(&self, path: &Path) -> Result<u64, PortError> {
        let out = self
            .git(path, &["rev-list", "--count", "HEAD", "--not", "--remotes"])
            .await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git rev-list failed in {}: {}",
                path.display(),
                out.stderr.trim()
            )));
        }
        out.stdout.trim().parse().map_err(|_| {
            PortError::internal(format!(
                "git rev-list printed no count in {}: {}",
                path.display(),
                out.stdout.trim()
            ))
        })
    }

    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        let refname = format!("refs/heads/{branch}");
        let out = self
            .git(root, &["rev-parse", "--verify", "--quiet", &refname])
            .await?;
        Ok(out.success())
    }

    async fn remote_branches(&self, root: &Path, limit: usize) -> Result<Vec<String>, PortError> {
        const PREFIX: &str = "refs/remotes/origin/";
        // One more than asked for: `origin/HEAD` may be among them.
        // git takes an `int`: a larger limit means no limit.
        let count = format!("--count={}", limit.saturating_add(1).min(i32::MAX as usize));
        let out = self
            .git(
                root,
                &[
                    "for-each-ref",
                    "--sort=-committerdate",
                    &count,
                    "--format=%(refname)",
                    PREFIX,
                ],
            )
            .await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git for-each-ref failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(out
            .stdout
            .lines()
            .filter_map(|l| l.strip_prefix(PREFIX))
            .filter(|b| !b.is_empty() && *b != "HEAD")
            .take(limit)
            .map(str::to_string)
            .collect())
    }

    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError> {
        // Git would read it as an option (`--orphan`, `-x`...).
        if base.starts_with('-') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("base `{base}` cannot start with `-`"),
            )
            .with_hint("pass a branch, tag or commit as the base"));
        }
        if self.branch_exists(root, branch).await? {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch `{branch}` already exists"),
            )
            .with_hint("pick another task name, or delete the branch with `git branch -D`"));
        }
        let occupied = std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some());
        if occupied {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists and is not empty", path.display()),
            )
            .with_hint("pick another task name, or remove that directory"));
        }
        // Asked for by its full name: the new branch tracks it, whatever `branch.autoSetupMerge`.
        let track = base.starts_with("refs/remotes/");
        let remote_base = format!("refs/remotes/origin/{base}");
        let mut base = base;
        if !self.resolves(root, base).await? && self.resolves(root, &remote_base).await? {
            base = &remote_base;
        }
        if !self.resolves(root, base).await? {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base `{base}` does not exist in {}", root.display()),
            )
            .with_hint("pass an existing branch, tag or commit as the base"));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", parent.display()))
            })?;
            self.exclude_internal_worktree_dir(root, parent).await?;
        }
        let path_str = path_arg(path)?;
        let mut args = vec!["worktree", "add", "-q"];
        if track {
            args.push("--track");
        } else {
            args.push("--no-track");
        }
        args.extend(["-b", branch, path_str, base]);
        let out = self.git(root, &args).await?;
        if !out.success() {
            // `worktree add` may have created the branch before failing.
            let _ = self.delete_branch(root, branch).await;
            return Err(PortError::internal(format!(
                "git worktree add failed: {}",
                out.stderr.trim()
            )));
        }
        Ok(())
    }

    async fn remove_worktree(
        &self,
        root: &Path,
        path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        // `git worktree list` reports canonical paths; callers may pass a symlinked or
        // otherwise non-canonical form, so compare canonical forms.
        let path = canonical_or_self(path);
        let known = self
            .list_worktrees(root)
            .await?
            .iter()
            .any(|e| e.path == path);
        if !known {
            return Ok(());
        }
        let path_str = path_arg(&path)?;
        let mut args = vec!["worktree", "remove"];
        // A worktree whose directory is already deleted from disk has nothing to lose,
        // and git refuses `worktree remove` on a missing directory without `--force`.
        if force || !path.exists() {
            args.push("--force");
        }
        args.push(path_str);
        let out = self.git(root, &args).await?;
        if out.success() {
            return Ok(());
        }
        let stderr = out.stderr.trim();
        if stderr.contains("contains modified or untracked files") || stderr.contains("is dirty") {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("worktree {} has local changes", path.display()),
            )
            .with_hint("commit or stash the changes, or pass --force to discard them"));
        }
        Err(PortError::internal(format!(
            "git worktree remove failed: {stderr}"
        )))
    }

    async fn local_branches(
        &self,
        root: &Path,
        default: &str,
    ) -> Result<Vec<LocalBranch>, PortError> {
        let out = self
            .git(
                root,
                &[
                    "for-each-ref",
                    "--format=%(objectname) %(refname:short)",
                    "refs/heads/",
                ],
            )
            .await?;
        if !out.success() {
            return Err(PortError::internal(format!(
                "git for-each-ref failed: {}",
                out.stderr.trim()
            )));
        }
        let remote = format!("refs/remotes/origin/{default}");
        let base = if self
            .git(root, &["rev-parse", "--verify", "--quiet", &remote])
            .await?
            .success()
        {
            remote
        } else {
            format!("refs/heads/{default}")
        };
        let mut branches = Vec::new();
        for (head, name) in out.stdout.lines().filter_map(|l| l.trim().split_once(' ')) {
            let tip = format!("refs/heads/{name}");
            let unpushed = self.count(root, &[&tip, "--not", "--remotes"]).await?;
            let ahead = self.count(root, &[&tip, "--not", &base]).await?;
            branches.push(LocalBranch {
                name: name.to_string(),
                head: head.to_string(),
                unpushed,
                ahead,
            });
        }
        Ok(branches)
    }

    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError> {
        if !self.branch_exists(root, branch).await? {
            return Ok(());
        }
        let out = self.git(root, &["branch", "-D", branch]).await?;
        if out.success() {
            Ok(())
        } else {
            Err(PortError::internal(format!(
                "git branch -D {branch} failed: {}",
                out.stderr.trim()
            )))
        }
    }

    async fn is_branch_merged(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        if !self.branch_exists(root, branch).await? {
            return Ok(true);
        }
        let branch_ref = format!("refs/heads/{branch}");
        let out = self
            .git(root, &["merge-base", "--is-ancestor", &branch_ref, "HEAD"])
            .await?;
        Ok(out.success())
    }

    async fn has_own_commits(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        if !self.branch_exists(root, branch).await? {
            return Ok(false);
        }
        let count = [
            &format!("refs/heads/{branch}"),
            "--not",
            &format!("--exclude={branch}"),
            "--branches",
            &format!("--exclude=*/{branch}"),
            "--remotes",
        ];
        Ok(self.count(root, &count).await? > 0)
    }

    async fn delete_branch_checked(
        &self,
        root: &Path,
        branch: &str,
        force: bool,
    ) -> Result<(), PortError> {
        if force {
            return self.delete_branch(root, branch).await;
        }
        if !self.branch_exists(root, branch).await? {
            return Ok(());
        }
        let out = self.git(root, &["branch", "-d", branch]).await?;
        if out.success() {
            return Ok(());
        }
        let stderr = out.stderr.trim();
        if stderr.contains("not fully merged") {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch {branch} has unmerged commits"),
            )
            .with_hint("merge it first, or pass --force to delete the unmerged branch"));
        }
        Err(PortError::internal(format!(
            "git branch -d {branch} failed: {stderr}"
        )))
    }

    async fn fetch_pr(
        &self,
        root: &Path,
        repo: &RepoSlug,
        id: ReviewId,
        number: u64,
        base_ref: &str,
    ) -> Result<FetchedPr, PortError> {
        // Git would read it as an option.
        if base_ref.starts_with('-') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("base `{base_ref}` cannot start with `-`"),
            )
            .with_hint("pass the name of the pull request's base branch"));
        }
        let full_base = format!("refs/heads/{base_ref}");
        if !self
            .git(root, &["check-ref-format", &full_base])
            .await?
            .success()
        {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("`{base_ref}` is not a valid branch name"),
            ));
        }
        let head_ref = format!("refs/vett/review/{id}/head");
        let base_ref_name = format!("refs/vett/review/{id}/base");
        let pr_spec = format!("+refs/pull/{number}/head:{head_ref}");
        let base_spec = format!("+{full_base}:{base_ref_name}");
        self.fetch_pr_specs(root, repo, number, &[&pr_spec, &base_spec])
            .await?;
        let head = self.resolve_commit(root, &head_ref).await?;
        let base = self.resolve_commit(root, &base_ref_name).await?;
        Ok(FetchedPr { head, base })
    }

    async fn fetch_pr_head(
        &self,
        root: &Path,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<String, PortError> {
        let head_ref = format!("refs/vett/pr/{number}/head");
        let pr_spec = format!("+refs/pull/{number}/head:{head_ref}");
        self.fetch_pr_specs(root, repo, number, &[&pr_spec]).await?;
        self.resolve_commit(root, &head_ref).await
    }

    async fn fetch_branch(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
    ) -> Result<(String, String), PortError> {
        if branch.is_empty() || branch.starts_with('-') || branch.contains(':') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("`{branch}` is not a branch name"),
            ));
        }
        let remote = self.remote_for(root, repo).await?;
        let tracking = format!("refs/remotes/{remote}/{branch}");
        let spec = format!("+refs/heads/{branch}:{tracking}");
        let out = self
            .git_timeout(
                root,
                &["fetch", "--quiet", "--no-tags", remote.as_str(), &spec],
                FETCH_TIMEOUT,
            )
            .await?;
        if !out.success() {
            let stderr = out.stderr.trim();
            let kind = if stderr.contains("couldn't find remote ref") {
                PortErrorKind::NotFound
            } else if stderr.contains("Could not resolve host")
                || stderr.contains("unable to access")
                || stderr.contains("Connection")
            {
                PortErrorKind::Unavailable
            } else {
                PortErrorKind::Internal
            };
            return Err(PortError::new(
                kind,
                format!("git fetch of branch {branch} from {remote} failed: {stderr}"),
            ));
        }
        let sha = self.resolve_commit(root, &tracking).await?;
        Ok((tracking, sha))
    }

    async fn delete_refs(&self, root: &Path, prefix: &str) -> Result<(), PortError> {
        if !prefix.starts_with("refs/vett/") || prefix.contains("..") || prefix.contains(' ') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("refuse to delete refs under `{prefix}`"),
            ));
        }
        let listed = self
            .git(root, &["for-each-ref", "--format=%(refname)", prefix])
            .await?;
        if !listed.success() {
            return Err(PortError::internal(format!(
                "git for-each-ref failed: {}",
                listed.stderr.trim()
            )));
        }
        for name in listed.stdout.lines().filter(|l| !l.is_empty()) {
            let out = self.git(root, &["update-ref", "-d", name]).await?;
            if !out.success() {
                return Err(PortError::internal(format!(
                    "git update-ref -d {name} failed: {}",
                    out.stderr.trim()
                )));
            }
        }
        Ok(())
    }

    async fn remove_empty_dir(&self, path: &Path) -> Result<(), PortError> {
        match std::fs::remove_dir(path) {
            Ok(()) => Ok(()),
            // Missing, or not empty: nothing to do.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(PortError::internal(format!(
                "cannot remove {}: {e}",
                path.display()
            ))),
        }
    }

    async fn merged_since(
        &self,
        root: &Path,
        repo: &RepoSlug,
        base: &str,
        branch: &str,
        since: vett_core::Timestamp,
    ) -> Result<bool, PortError> {
        let Some(base_ref) = self.tracking_or_local(root, repo, base).await? else {
            return Ok(false);
        };
        check_branch_name(self, root, branch).await?;
        let branch_ref = format!("refs/heads/{branch}");
        if !self.resolves(root, &branch_ref).await? {
            return Ok(false);
        }
        let time = self
            .git(root, &["log", "-1", "--format=%ct", &branch_ref])
            .await?;
        let committed: i64 = time.stdout.trim().parse().unwrap_or(i64::MIN);
        // Commit times are whole seconds: one in `since`'s own second may be the commit
        // the branch started from, so only a later second counts.
        if committed <= since.as_second() {
            return Ok(false);
        }
        let ancestor = self
            .git(
                root,
                &["merge-base", "--is-ancestor", &branch_ref, &base_ref],
            )
            .await?;
        Ok(ancestor.success())
    }

    async fn compare(
        &self,
        root: &Path,
        repo: &RepoSlug,
        base: &str,
        branch: &str,
        max_diff: usize,
    ) -> Result<Comparison, PortError> {
        let Some(base_ref) = self.tracking_or_local(root, repo, base).await? else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base branch `{base}` does not exist"),
            )
            .with_hint("fetch it (`git fetch`), or pick another base"));
        };
        check_branch_name(self, root, branch).await?;
        let branch_ref = format!("refs/heads/{branch}");
        if !self.resolves(root, &branch_ref).await? {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("branch `{branch}` does not exist"),
            ));
        }
        let merge_from = self.resolve_commit(root, &base_ref).await?;
        let range = format!("{base_ref}..{branch_ref}");
        let count = self
            .stdout(
                root,
                &["rev-list", "--count", &range],
                DIFF_TIMEOUT,
                "git rev-list",
            )
            .await?;
        let ahead = count.trim().parse().unwrap_or(0);
        let merge_base = self
            .git(root, &["merge-base", &base_ref, &branch_ref])
            .await?;
        let from = if merge_base.success() {
            merge_base.stdout.trim().to_string()
        } else {
            merge_from.clone()
        };
        let diff_args = |stat: bool| {
            let mut a = vec![
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
            ];
            if stat {
                a.push("--stat=120");
            }
            a
        };
        let mut args = diff_args(true);
        args.extend([from.as_str(), branch_ref.as_str()]);
        let stat = self
            .stdout(root, &args, DIFF_TIMEOUT, "git diff --stat")
            .await?;
        let mut args = diff_args(false);
        args.extend([from.as_str(), branch_ref.as_str()]);
        let diff = self.stdout(root, &args, DIFF_TIMEOUT, "git diff").await?;
        let (diff, diff_truncated) = authoring::cap_bytes(&diff, max_diff);
        let max = format!("--max-count={MAX_COMMITS}");
        let log = self
            .stdout(
                root,
                &["log", "--no-color", &max, "--format=%B%x00", &range],
                DIFF_TIMEOUT,
                "git log",
            )
            .await?;
        let mut commits: Vec<String> = log
            .split('\0')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .collect();
        commits.reverse();
        Ok(Comparison {
            base_rev: merge_from,
            ahead,
            stat: stat.trim_end().to_string(),
            diff,
            diff_truncated,
            commits,
        })
    }

    async fn snapshot(&self, path: &Path) -> Result<String, PortError> {
        // An index of its own: what the person staged stays as it is.
        let dir = tempfile::Builder::new()
            .prefix("vett-snapshot-")
            .tempdir()
            .map_err(|e| PortError::internal(format!("cannot make a directory: {e}")))?;
        let index = dir.path().join("index");
        let own = self
            .stdout(
                path,
                &["rev-parse", "--path-format=absolute", "--git-path", "index"],
                DIFF_TIMEOUT,
                "git rev-parse",
            )
            .await?;
        // Starting from it, only what changed is read. A new worktree may have none.
        let _ = std::fs::copy(own.trim_end_matches('\n'), &index);
        let index = index.display().to_string();
        let env = [("GIT_INDEX_FILE", index.as_str())];
        for (args, what) in [
            (["add", "--all"].as_slice(), "git add"),
            (["write-tree"].as_slice(), "git write-tree"),
        ] {
            let out = self.git_env(path, args, DIFF_TIMEOUT, &env).await?;
            if !out.success() {
                return Err(PortError::internal(format!(
                    "{what} failed in {}: {}",
                    path.display(),
                    out.stderr.trim()
                )));
            }
            if what == "git write-tree" {
                return Ok(out.stdout.trim().to_owned());
            }
        }
        Err(PortError::internal("git wrote no tree"))
    }

    async fn changes(
        &self,
        path: &Path,
        from: &str,
        to: &str,
        max_diff: usize,
    ) -> Result<vett_core::workflow::prompt::Changes, PortError> {
        for tree in [from, to] {
            if tree.is_empty() || !tree.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(PortError::new(
                    PortErrorKind::Invalid,
                    format!("`{tree}` is no snapshot"),
                ));
            }
        }
        let args = |stat: &'static str| {
            [
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                stat,
                from,
                to,
            ]
        };
        let stat = self
            .stdout(path, &args("--stat=120"), DIFF_TIMEOUT, "git diff --stat")
            .await?;
        let diff = self
            .stdout(path, &args("--patch"), DIFF_TIMEOUT, "git diff")
            .await?;
        let (diff, truncated) = authoring::cap_bytes(&diff, max_diff);
        Ok(vett_core::workflow::prompt::Changes {
            stat: stat.trim_end().to_owned(),
            diff,
            truncated,
        })
    }

    async fn push_branch(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
    ) -> Result<String, PortError> {
        check_branch_name(self, root, branch).await?;
        let local = format!("refs/heads/{branch}");
        if !self.resolves(root, &local).await? {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("branch `{branch}` does not exist"),
            ));
        }
        let remote = self.remote_for(root, repo).await?;
        // No `+` in the refspec and no --force: a push that is not a fast-forward is refused.
        let spec = format!("{local}:{local}");
        let out = self
            .git_timeout(
                root,
                &["push", "--porcelain", "--set-upstream", &remote, &spec],
                FETCH_TIMEOUT,
            )
            .await?;
        if out.success() {
            Ok(remote)
        } else {
            let mut text = out.stderr.clone();
            // --porcelain reports a rejected ref on stdout.
            text.push('\n');
            text.push_str(&out.stdout);
            Err(classify_push_failure(branch, &text))
        }
    }

    async fn files_at(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
        paths: &[&str],
        dirs: &[&str],
        max_bytes: usize,
    ) -> Result<Vec<RepoFile>, PortError> {
        let Some(rev) = self.tracking_or_local(root, repo, branch).await? else {
            return Ok(Vec::new());
        };
        let mut args = vec!["ls-tree", "-z", "--long", "--full-name", rev.as_str()];
        let dir_specs: Vec<String> = dirs
            .iter()
            .map(|d| format!("{}/", d.trim_end_matches('/')))
            .collect();
        let specs: Vec<&str> = paths
            .iter()
            .copied()
            .chain(dir_specs.iter().map(String::as_str))
            .filter(|p| !p.is_empty() && !p.starts_with('-') && !p.starts_with(':'))
            .collect();
        if specs.is_empty() {
            return Ok(Vec::new());
        }
        args.extend(specs);
        let listing = self
            .stdout(root, &args, Duration::from_secs(15), "git ls-tree")
            .await?;
        let mut out = Vec::new();
        for (oid, size, path) in parse_ls_tree(&listing) {
            if usize::try_from(size).map_or(true, |s| s > max_bytes) {
                continue;
            }
            let blob = self.git(root, &["cat-file", "blob", &oid]).await?;
            if !blob.success() || blob.stdout.contains('\u{FFFD}') {
                continue;
            }
            out.push(RepoFile {
                path,
                content: blob.stdout,
            });
        }
        Ok(out)
    }

    async fn add_detached_worktree(
        &self,
        root: &Path,
        path: &Path,
        rev: &str,
    ) -> Result<(), PortError> {
        if rev.starts_with('-') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("revision `{rev}` cannot start with `-`"),
            ));
        }
        if std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_some()) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists and is not empty", path.display()),
            ));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PortError::internal(format!("cannot create {}: {e}", parent.display()))
            })?;
            self.exclude_internal_worktree_dir(root, parent).await?;
        }
        let path = canonical_or_self(path);
        let path_str = path_arg(&path)?;
        let commit = format!("{rev}^{{commit}}");
        if !self
            .git(root, &["rev-parse", "--verify", "--quiet", &commit])
            .await?
            .success()
        {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("revision `{rev}` does not exist in {}", root.display()),
            ));
        }
        // The checkout is untrusted: symlinks become plain files holding their target, so
        // nothing written or read through the tree can reach outside it. LFS objects are not
        // needed for a review, and smudging would read the PR's `.lfsconfig`. No hook runs:
        // a relative `core.hooksPath` resolves inside the new tree, to hooks the PR wrote,
        // and a relative `core.fsmonitor` likewise.
        let out = self
            .git_env(
                root,
                &[
                    "-c",
                    "core.symlinks=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.fsmonitor=false",
                    "worktree",
                    "add",
                    "-q",
                    "--detach",
                    path_str,
                    rev,
                ],
                CHECKOUT_TIMEOUT,
                &[("GIT_LFS_SKIP_SMUDGE", "1")],
            )
            .await?;
        if out.success() {
            Ok(())
        } else {
            Err(PortError::internal(format!(
                "git worktree add failed: {}",
                out.stderr.trim()
            )))
        }
    }

    async fn worktree_git_status(
        &self,
        root: &Path,
        path: &Path,
        default_branch: &str,
        since: Option<vett_core::Timestamp>,
    ) -> Result<WorktreeGitStatus, PortError> {
        // Two cheap processes describe the repository: its remotes, and every remote-tracking
        // ref plus the local default branch with their commits.
        let remotes_out = self.git(root, &["remote"]).await?;
        let has_configured_remote = remotes_out.success() && !remotes_out.stdout.trim().is_empty();
        let local_default = format!("refs/heads/{default_branch}");
        let origin_default = format!("refs/remotes/origin/{default_branch}");
        let refs_out = self
            .git(
                root,
                &[
                    "for-each-ref",
                    "--format=%(objectname) %(refname)",
                    "refs/remotes/",
                    &local_default,
                ],
            )
            .await?;
        let refs: Vec<(&str, &str)> = if refs_out.success() {
            refs_out
                .stdout
                .lines()
                .filter_map(|l| l.split_once(' '))
                .collect()
        } else {
            Vec::new()
        };
        let remote_refs: Vec<&(&str, &str)> = refs
            .iter()
            .filter(|(_, name)| name.starts_with("refs/remotes/"))
            .collect();
        let has_remotes = has_configured_remote || !remote_refs.is_empty();
        let mut base_shas: Vec<String> = Vec::new();
        for candidate in [&origin_default, &local_default] {
            if let Some((sha, _)) = refs.iter().find(|(_, name)| name == candidate)
                && !base_shas.iter().any(|b| b == sha)
            {
                base_shas.push((*sha).to_string());
            }
        }

        let head_out = self
            .git(path, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await?;
        if !head_out.success() {
            let unpushed = if has_remotes {
                self.unpushed_commits(path).await?
            } else {
                0
            };
            return Ok(WorktreeGitStatus {
                has_remotes,
                unpushed,
                merged_into_default: false,
            });
        }
        let head_sha = head_out.stdout.trim().to_string();

        let unpushed = if has_remotes {
            let fingerprint = remote_refs
                .iter()
                .fold(String::new(), |mut acc, (sha, name)| {
                    acc.push_str(sha);
                    acc.push_str(name);
                    acc.push('\n');
                    acc
                });
            let key = (head_sha.clone(), fingerprint);
            let cached = self.cache_lock().unpushed.get(&key).copied();
            if let Some(n) = cached {
                n
            } else {
                let n = self.unpushed_commits(path).await?;
                self.cache_lock().insert_unpushed(key, n);
                n
            }
        } else {
            0
        };

        let since_secs = since.map(vett_core::Timestamp::as_second);
        let key = (head_sha.clone(), base_shas.clone(), since_secs);
        let cached = self.cache_lock().merged.get(&key).copied();
        let merged_into_default = if let Some(m) = cached {
            m
        } else {
            let mut merged = false;
            for base_sha in &base_shas {
                if self
                    .is_merged_into_base(root, base_sha, &head_sha, since_secs)
                    .await?
                {
                    merged = true;
                    break;
                }
            }
            self.cache_lock().insert_merged(key, merged);
            merged
        };

        Ok(WorktreeGitStatus {
            has_remotes,
            unpushed,
            merged_into_default,
        })
    }
}

/// Most cached answers kept before the caches are emptied.
const STATUS_CACHE_LIMIT: usize = 4096;

/// Answers of [`Vcs::worktree_git_status`] that cannot change while their inputs do not:
/// whether a commit is merged into a base commit, and how many commits are unpushed given
/// the remote-tracking refs. They save the expensive git walks on every refresh.
#[derive(Default)]
struct StatusCache {
    /// (head, base commits, task creation second) → merged.
    merged: HashMap<(String, Vec<String>, Option<i64>), bool>,
    /// (head, remote-tracking refs listing) → unpushed commits.
    unpushed: HashMap<(String, String), u64>,
}

impl StatusCache {
    fn insert_merged(&mut self, key: (String, Vec<String>, Option<i64>), merged: bool) {
        if self.merged.len() >= STATUS_CACHE_LIMIT {
            self.merged.clear();
        }
        self.merged.insert(key, merged);
    }

    fn insert_unpushed(&mut self, key: (String, String), n: u64) {
        if self.unpushed.len() >= STATUS_CACHE_LIMIT {
            self.unpushed.clear();
        }
        self.unpushed.insert(key, n);
    }
}

impl GitVcs {
    fn cache_lock(&self) -> std::sync::MutexGuard<'_, StatusCache> {
        self.status_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the work of `head_sha` is in `base_sha`. A branch with no commits of its own
    /// is never merged: being an ancestor of the base only counts when the branch tip was
    /// committed after the task started (`since`), or when a merge commit on the base took
    /// the tip in as a merged-in (non-first) parent.
    async fn is_merged_into_base(
        &self,
        root: &Path,
        base_sha: &str,
        head_sha: &str,
        since: Option<i64>,
    ) -> Result<bool, PortError> {
        let ahead = if head_sha == base_sha {
            0
        } else {
            self.count(root, &[head_sha, "--not", base_sha]).await?
        };
        if ahead == 0 {
            if let Some(since) = since {
                let time = self
                    .git(root, &["log", "-1", "--format=%ct", head_sha])
                    .await?;
                let committed: i64 = time.stdout.trim().parse().unwrap_or(i64::MIN);
                if committed > since {
                    return Ok(true);
                }
            }
            if head_sha == base_sha {
                return Ok(false);
            }
            let range = format!("{head_sha}..{base_sha}");
            let merges = self
                .git(
                    root,
                    &[
                        "rev-list",
                        "--merges",
                        "--ancestry-path",
                        "--parents",
                        &range,
                    ],
                )
                .await?;
            return Ok(merges.success()
                && merges.stdout.lines().any(|line| {
                    // `<merge> <first parent> <merged-in parents…>`
                    line.split_whitespace().skip(2).any(|p| p == head_sha)
                }));
        }

        // Rebase / cherry-pick equivalence: all commits on `head_sha` have equivalent patches in `base_sha`.
        let cherry = self.git(root, &["cherry", base_sha, head_sha]).await?;
        if cherry.success()
            && !cherry.stdout.trim().is_empty()
            && !cherry.stdout.lines().any(|l| l.starts_with('+'))
        {
            return Ok(true);
        }

        // Squash-merge equivalence: `head_sha` introduced real changes relative to its merge-base
        // with `base_sha`, and merging `head_sha` into `base_sha` leaves `base_sha^{tree}` unchanged.
        let mb_out = self.git(root, &["merge-base", base_sha, head_sha]).await?;
        if !mb_out.success() {
            return Ok(false);
        }
        let merge_base = mb_out.stdout.trim();
        let diff = self
            .git(root, &["diff", "--quiet", merge_base, head_sha])
            .await?;
        if diff.code != Some(1) {
            return Ok(false);
        }
        let Some(merge_tree) = self.scratch_merge_tree(root, base_sha, head_sha).await? else {
            return Ok(false);
        };
        let base_tree = self
            .git(
                root,
                &["rev-parse", "--verify", &format!("{base_sha}^{{tree}}")],
            )
            .await?;
        Ok(base_tree.success() && merge_tree == base_tree.stdout.trim())
    }

    /// The tree `git merge-tree --write-tree` makes of `base` and `head`, or `None` when they
    /// conflict. The objects it writes go to a throwaway directory, so the check leaves
    /// nothing behind in the repository.
    async fn scratch_merge_tree(
        &self,
        root: &Path,
        base: &str,
        head: &str,
    ) -> Result<Option<String>, PortError> {
        let common = self
            .git(
                root,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
            )
            .await?;
        if !common.success() {
            return Ok(None);
        }
        let objects = PathBuf::from(common.stdout.trim()).join("objects");
        let scratch = tempfile::tempdir()
            .map_err(|e| PortError::internal(format!("cannot create a scratch directory: {e}")))?;
        let scratch_dir = scratch.path().display().to_string();
        let objects_dir = objects.display().to_string();
        let out = self
            .git_env(
                root,
                &["merge-tree", "--write-tree", base, head],
                Duration::from_secs(15),
                &[
                    ("GIT_OBJECT_DIRECTORY", &scratch_dir),
                    ("GIT_ALTERNATE_OBJECT_DIRECTORIES", &objects_dir),
                ],
            )
            .await?;
        if !out.success() {
            return Ok(None);
        }
        Ok(out.stdout.lines().next().map(|l| l.trim().to_string()))
    }
}

/// `Invalid` unless `branch` is a valid branch name that cannot be read as an option.
async fn check_branch_name(git: &GitVcs, root: &Path, branch: &str) -> Result<(), PortError> {
    let full = format!("refs/heads/{branch}");
    if branch.starts_with('-') || !git.git(root, &["check-ref-format", &full]).await?.success() {
        return Err(PortError::new(
            PortErrorKind::Invalid,
            format!("`{branch}` is not a valid branch name"),
        ));
    }
    Ok(())
}

/// Maps a failed `git push`'s stderr to an error. A rejection (the remote has commits the
/// branch lacks, or a hook refused it) is `Conflict`.
pub fn classify_push_failure(branch: &str, stderr: &str) -> PortError {
    let text = stderr.trim();
    let kind = if text.contains("[rejected]")
        || text.contains("[remote rejected]")
        || text.contains("non-fast-forward")
        || text.contains("fetch first")
        || text.contains("failed to push some refs")
    {
        PortErrorKind::Conflict
    } else if text.contains("Authentication failed")
        || text.contains("Permission denied")
        || text.contains("could not read Username")
        || text.contains("403")
    {
        PortErrorKind::Auth
    } else if text.contains("Could not resolve host")
        || text.contains("unable to access")
        || text.contains("Connection")
        || text.contains("timed out")
    {
        PortErrorKind::Unavailable
    } else {
        PortErrorKind::Internal
    };
    let detail = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("; ");
    PortError::new(kind, format!("git push of {branch} failed: {detail}"))
}

/// The blobs of `git ls-tree -z --long` output: (object id, size, path). Symlinks,
/// submodules and trees are left out.
pub fn parse_ls_tree(text: &str) -> Vec<(String, u64, String)> {
    text.split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let mut parts = meta.split_whitespace();
            let mode = parts.next()?;
            let kind = parts.next()?;
            let oid = parts.next()?;
            let size = parts.next()?.parse().ok()?;
            (kind == "blob" && (mode == "100644" || mode == "100755"))
                .then(|| (oid.to_string(), size, path.to_string()))
        })
        .collect()
}

fn path_arg(path: &Path) -> Result<&str, PortError> {
    path.to_str().ok_or_else(|| {
        PortError::new(
            PortErrorKind::Invalid,
            format!("{} is not valid UTF-8", path.display()),
        )
    })
}

/// The canonical form of `path`; when it no longer exists, its canonical parent joined with
/// its final component; otherwise `path` unchanged.
fn canonical_or_self(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    match (path.parent().map(std::fs::canonicalize), path.file_name()) {
        (Some(Ok(parent)), Some(name)) => parent.join(name),
        _ => path.to_path_buf(),
    }
}
