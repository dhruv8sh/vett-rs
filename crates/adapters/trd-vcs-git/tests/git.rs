use std::path::{Path, PathBuf};
use std::process::Command;

use trd_core::error::PortErrorKind;
use trd_core::ports::Vcs;
use trd_core::project::RepoSlug;
use trd_vcs_git::GitVcs;
use trd_vcs_git::parse::{parse_github_remote, parse_worktree_porcelain};

#[test]
fn parses_github_remotes() {
    let widget = Some(RepoSlug::new("acme", "widget"));
    for url in [
        "https://github.com/acme/widget.git",
        "https://github.com/acme/widget",
        "https://github.com/acme/widget/",
        "git@github.com:acme/widget.git",
        "ssh://git@github.com/acme/widget.git",
    ] {
        assert_eq!(parse_github_remote(url), widget, "{url}");
    }
    assert_eq!(
        parse_github_remote("https://gitlab.com/acme/widget.git"),
        None
    );
    assert_eq!(parse_github_remote("git@github.com:acme"), None);
}

#[test]
fn parses_worktree_porcelain() {
    let text = "worktree /src/widget\nHEAD aaa\nbranch refs/heads/main\n\n\
                worktree /wt/feature\nHEAD bbb\ndetached\n\n\
                worktree /src/bare.git\nbare\n";
    let entries = parse_worktree_porcelain(text);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].path, PathBuf::from("/src/widget"));
    assert_eq!(entries[0].branch.as_deref(), Some("main"));
    assert_eq!(entries[0].head, "aaa");
    assert!(entries[1].detached && entries[1].branch.is_none());
    assert!(entries[2].bare);
}

/// Runs git with a hermetic config so the user's global hooks, signing and templates cannot interfere.
fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

/// A canonicalized temp dir containing `widget/` with one commit and a GitHub origin.
fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap().join("widget");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("README.md"), "hi\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "init"]);
    git(
        &root,
        &["remote", "add", "origin", "git@github.com:acme/widget.git"],
    );
    (tmp, root)
}

#[tokio::test]
async fn discover_from_subdirectory() {
    let (_tmp, root) = repo();
    std::fs::create_dir(root.join("src")).unwrap();
    let info = GitVcs::new("git")
        .discover(&root.join("src"))
        .await
        .unwrap();
    assert_eq!(info.root, root);
    assert_eq!(info.repo, Some(RepoSlug::new("acme", "widget")));
    assert_eq!(info.default_branch, "main");
}

#[tokio::test]
async fn discover_from_linked_worktree_returns_main_root() {
    let (tmp, root) = repo();
    let wt = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("wt-feature");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            wt.to_str().unwrap(),
        ],
    );
    let info = GitVcs::new("git").discover(&wt).await.unwrap();
    assert_eq!(info.root, root);

    let entries = GitVcs::new("git").list_worktrees(&root).await.unwrap();
    let paths: Vec<PathBuf> = entries.iter().map(|e| e.path.clone()).collect();
    assert_eq!(paths, vec![root.clone(), wt]);
    assert_eq!(entries[1].branch.as_deref(), Some("feature"));
}

#[tokio::test]
async fn repo_without_origin_has_no_slug() {
    let (_tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    assert_eq!(GitVcs::new("git").discover(&root).await.unwrap().repo, None);
}

#[tokio::test]
async fn outside_a_repo_is_not_found() {
    let tmp = tempfile::tempdir().unwrap();
    let err = GitVcs::new("git").discover(tmp.path()).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound);
    assert!(err.message.contains("not inside a git repository"));
}
