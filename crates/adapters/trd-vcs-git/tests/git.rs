use std::path::{Path, PathBuf};
use std::process::Command;

use trd_core::error::PortErrorKind;
use trd_core::ids::ReviewId;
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

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[tokio::test]
async fn create_and_remove_a_worktree_on_a_new_branch() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("worktrees/widget/fix-login");

    assert!(!vcs.branch_exists(&root, "trd/fix-login").await.unwrap());
    vcs.create_worktree(&root, &wt, "trd/fix-login", "main")
        .await
        .unwrap();
    assert!(
        wt.join("README.md").exists(),
        "parents created, checkout done"
    );
    assert!(vcs.branch_exists(&root, "trd/fix-login").await.unwrap());
    assert_eq!(
        git_out(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "trd/fix-login"
    );

    vcs.remove_worktree(&root, &wt, false).await.unwrap();
    assert!(!wt.exists());
    vcs.remove_worktree(&root, &wt, false)
        .await
        .expect("removing a removed worktree is fine");
    vcs.delete_branch(&root, "trd/fix-login").await.unwrap();
    assert!(!vcs.branch_exists(&root, "trd/fix-login").await.unwrap());
    vcs.delete_branch(&root, "trd/fix-login")
        .await
        .expect("deleting a missing branch is fine");
}

#[tokio::test]
async fn existing_branch_or_path_is_a_conflict_and_leaves_nothing() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    git(&root, &["branch", "taken"]);

    let err = vcs
        .create_worktree(&root, &base.join("a"), "taken", "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(!base.join("a").exists());

    std::fs::create_dir(base.join("occupied")).unwrap();
    std::fs::write(base.join("occupied/file"), "x").unwrap();
    let err = vcs
        .create_worktree(&root, &base.join("occupied"), "fresh", "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(!vcs.branch_exists(&root, "fresh").await.unwrap());
}

#[tokio::test]
async fn missing_base_is_not_found() {
    let (tmp, root) = repo();
    let err = GitVcs::new("git")
        .create_worktree(&root, &tmp.path().join("x"), "x", "no-such-base")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
    assert!(err.message.contains("no-such-base"));
}

#[tokio::test]
async fn a_base_that_looks_like_an_option_is_invalid() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = tmp.path().join("x");
    for base in ["-x", "--orphan", "--detach"] {
        let err = vcs
            .create_worktree(&root, &wt, "trd/x", base)
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid, "{base}: {err:?}");
        assert!(err.hint.is_some(), "{err:?}");
    }
    assert!(!wt.exists());
    assert!(!vcs.branch_exists(&root, "trd/x").await.unwrap());
}

/// Git's messages are matched in English, so every invocation runs in the C locale.
#[tokio::test]
async fn git_runs_in_the_c_locale() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("git");
    std::fs::write(
        &fake,
        "#!/bin/sh\nprintf 'worktree /%s-%s\\nHEAD x\\n' \"$LC_ALL\" \"$LANG\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let entries = GitVcs::new(&fake).list_worktrees(dir.path()).await.unwrap();
    assert_eq!(entries[0].path, PathBuf::from("/C-C"));
}

#[tokio::test]
async fn dirty_worktree_needs_force() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt");
    vcs.create_worktree(&root, &wt, "trd/dirty", "main")
        .await
        .unwrap();
    std::fs::write(wt.join("new.txt"), "untracked\n").unwrap();

    let err = vcs.remove_worktree(&root, &wt, false).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(err.hint.as_deref().unwrap().contains("--force"));
    assert!(wt.exists());

    vcs.remove_worktree(&root, &wt, true).await.unwrap();
    assert!(!wt.exists());
}

#[tokio::test]
async fn removal_works_through_a_symlink_or_non_canonical_path() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let wt = base.join("wt");
    vcs.create_worktree(&root, &wt, "trd/sym", "main")
        .await
        .unwrap();

    let link = base.join("link");
    std::os::unix::fs::symlink(&base, &link).unwrap();
    vcs.remove_worktree(&root, &link.join("wt"), false)
        .await
        .unwrap();
    assert!(!wt.exists(), "removed through a symlinked parent");

    vcs.create_worktree(&root, &wt, "trd/dots", "main")
        .await
        .unwrap();
    let dotted = base.join("./wt");
    vcs.remove_worktree(&root, &dotted, false).await.unwrap();
    assert!(!wt.exists(), "removed through a non-canonical path");
}

/// `(tmp, clone, pr_head)`: a bare "origin" with `main` and a GitHub-style
/// `refs/pull/1/head` (one commit ahead of main), and a clone of it.
fn widget() -> RepoSlug {
    RepoSlug::new("acme", "widget")
}

fn rid(n: u128) -> ReviewId {
    format!("00000000-0000-7000-8000-{n:012}").parse().unwrap()
}

fn repo_with_pull() -> (tempfile::TempDir, PathBuf, String) {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let origin = base.join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    let seed = base.join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("a.txt"), "one\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "base"]);
    git(
        &seed,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&seed, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(seed.join("a.txt"), "one\ntwo\n").unwrap();
    git(&seed, &["commit", "-q", "-am", "change"]);
    git(&seed, &["push", "-q", "origin", "feature:refs/pull/1/head"]);
    let head = git_out(&seed, &["rev-parse", "HEAD"]).trim().to_string();
    let root = base.join("widget");
    git(
        &base,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );
    (tmp, root, head)
}

#[tokio::test]
async fn fetch_pr_and_review_in_a_detached_worktree() {
    let (tmp, root, head) = repo_with_pull();
    let vcs = GitVcs::new("git");
    let base = git_out(&root, &["rev-parse", "origin/main"])
        .trim()
        .to_string();
    let fetched = vcs
        .fetch_pr(&root, &widget(), rid(1), 1, "main")
        .await
        .unwrap();
    assert_eq!(
        (fetched.head.as_str(), fetched.base.as_str()),
        (head.as_str(), base.as_str())
    );
    // Idempotent; a second review of the same PR has its own refs.
    assert_eq!(
        vcs.fetch_pr(&root, &widget(), rid(1), 1, "main")
            .await
            .unwrap(),
        fetched
    );
    assert_eq!(
        vcs.fetch_pr(&root, &widget(), rid(2), 1, "main")
            .await
            .unwrap(),
        fetched
    );
    let refs = git_out(&root, &["for-each-ref", "--format=%(refname)", "refs/trd/"]);
    assert_eq!(refs.lines().count(), 4, "{refs}");
    let diff = git_out(
        &root,
        &["diff", "--name-only", &fetched.base, &fetched.head],
    );
    assert_eq!(diff.trim(), "a.txt");
    let wt = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("reviews/x/wt");
    vcs.add_detached_worktree(&root, &wt, &head).await.unwrap();
    assert_eq!(git_out(&wt, &["rev-parse", "HEAD"]).trim(), head);
    assert_eq!(git_out(&wt, &["branch", "--show-current"]).trim(), "");
    let entries = vcs.list_worktrees(&root).await.unwrap();
    assert!(entries.iter().any(|e| e.path == wt && e.detached));
    // No branch was created for it.
    assert!(!vcs.branch_exists(&root, "wt").await.unwrap());

    vcs.remove_worktree(&root, &wt, true).await.unwrap();
    assert!(!wt.exists());
    assert_eq!(vcs.list_worktrees(&root).await.unwrap().len(), 1);

    // Clean-up: only the named review's refs and an empty directory go.
    vcs.delete_refs(&root, &format!("refs/trd/review/{}/", rid(1)))
        .await
        .unwrap();
    let refs = git_out(&root, &["for-each-ref", "--format=%(refname)", "refs/trd/"]);
    assert_eq!(refs.lines().count(), 2, "{refs}");
    assert!(refs.lines().all(|l| l.contains(&rid(2).to_string())));
    vcs.delete_refs(&root, &format!("refs/trd/review/{}/", rid(1)))
        .await
        .unwrap();
    assert_eq!(
        vcs.delete_refs(&root, "refs/heads/")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::Invalid
    );
    assert!(git_out(&root, &["branch", "--list", "main"]).contains("main"));
    let dir = wt.parent().unwrap();
    assert!(dir.exists());
    vcs.remove_empty_dir(dir).await.unwrap();
    assert!(!dir.exists());
    vcs.remove_empty_dir(dir).await.unwrap();
    std::fs::create_dir_all(dir.join("keep")).unwrap();
    vcs.remove_empty_dir(dir).await.unwrap();
    assert!(dir.join("keep").exists());
}

#[tokio::test]
async fn fetch_pr_rejects_bad_bases_and_missing_pulls() {
    let (_tmp, root, _head) = repo_with_pull();
    let vcs = GitVcs::new("git");
    for base in ["--upload-pack=x", "-x", "a b", "a..b", ""] {
        let err = vcs
            .fetch_pr(&root, &widget(), rid(1), 1, base)
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid, "{base:?}");
    }
    let err = vcs
        .fetch_pr(&root, &widget(), rid(1), 99, "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
    let err = vcs
        .fetch_pr(&root, &widget(), rid(1), 1, "no-such-branch")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
}

#[tokio::test]
async fn detached_worktree_refuses_bad_input() {
    let (tmp, root, head) = repo_with_pull();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt");
    assert_eq!(
        vcs.add_detached_worktree(&root, &wt, "--orphan")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::Invalid
    );
    assert_eq!(
        vcs.add_detached_worktree(&root, &wt, "refs/trd/pr/99")
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::NotFound
    );
    assert!(!wt.exists());
    vcs.fetch_pr(&root, &widget(), rid(1), 1, "main")
        .await
        .unwrap();
    vcs.add_detached_worktree(&root, &wt, &head).await.unwrap();
    assert_eq!(
        vcs.add_detached_worktree(&root, &wt, &head)
            .await
            .unwrap_err()
            .kind,
        PortErrorKind::Conflict
    );
}

#[tokio::test]
async fn fetch_uses_the_remote_that_names_the_repository() {
    // origin is a fork without the PR; `upstream` is acme/widget and holds refs/pull/1/head.
    let (tmp, root, head) = repo_with_pull();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let upstream = base.join("origin.git");
    let fork = base.join("fork.git");
    std::fs::create_dir(&fork).unwrap();
    git(&fork, &["init", "-q", "--bare", "-b", "main"]);
    git(&root, &["push", "-q", fork.to_str().unwrap(), "main"]);
    git(&root, &["remote", "rename", "origin", "upstream"]);
    git(&root, &["remote", "add", "origin", fork.to_str().unwrap()]);
    let vcs = GitVcs::new("git");

    // `upstream` has a GitHub URL (rewritten to the local bare repository for the fetch);
    // origin's URL names no GitHub repository.
    git(
        &root,
        &[
            "remote",
            "set-url",
            "upstream",
            "git@github.com:Acme/Widget.git",
        ],
    );
    git(
        &root,
        &[
            "config",
            &format!("url.{}.insteadOf", upstream.display()),
            "git@github.com:Acme/Widget.git",
        ],
    );
    let fetched = vcs
        .fetch_pr(&root, &widget(), rid(1), 1, "main")
        .await
        .unwrap();
    assert_eq!(fetched.head, head);

    // With no matching remote it falls back to origin (the fork), which has no PR ref.
    let other = RepoSlug::new("someone", "else");
    let err = vcs
        .fetch_pr(&root, &other, rid(2), 1, "main")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
}

#[tokio::test]
async fn detached_worktree_checks_out_symlinks_as_plain_files() {
    let (tmp, root) = repo();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::write(base.join("secret"), "top secret\n").unwrap();
    std::os::unix::fs::symlink(base.join("secret"), root.join("leak")).unwrap();
    std::fs::create_dir(root.join("dir")).unwrap();
    std::os::unix::fs::symlink("../../..", root.join("dir/up")).unwrap();
    std::os::unix::fs::symlink("../outside", root.join(".trd-review")).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "links"]);
    let head = git_out(&root, &["rev-parse", "HEAD"]).trim().to_string();
    let wt = base.join("wt");
    GitVcs::new("git")
        .add_detached_worktree(&root, &wt, &head)
        .await
        .unwrap();
    for (name, target) in [
        ("leak", base.join("secret").display().to_string()),
        ("dir/up", "../../..".to_string()),
        (".trd-review", "../outside".to_string()),
    ] {
        let p = wt.join(name);
        let meta = std::fs::symlink_metadata(&p).unwrap();
        assert!(meta.is_file(), "{name} was checked out as a symlink");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), target, "{name}");
    }
}

/// Points `refs/remotes/origin/<name>` at a new commit made at `date`.
fn remote_branch(root: &Path, name: &str, date: &str) {
    let tree = git_out(root, &["rev-parse", "HEAD^{tree}"]);
    let out = Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(["commit-tree", tree.trim(), "-p", "HEAD", "-m", name])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_DATE", date)
        .output()
        .unwrap();
    assert!(out.status.success());
    let commit = String::from_utf8(out.stdout).unwrap();
    git(
        root,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{name}"),
            commit.trim(),
        ],
    );
}

#[tokio::test]
async fn remote_branches_are_newest_first_capped_and_without_head() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let none = vcs.remote_branches(&root, 10).await.unwrap();
    assert!(none.is_empty(), "{none:?}");
    remote_branch(&root, "main", "2026-01-01T00:00:00Z");
    remote_branch(&root, "release/2.1", "2026-03-01T00:00:00Z");
    remote_branch(&root, "old", "2025-01-01T00:00:00Z");
    git(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    assert_eq!(
        vcs.remote_branches(&root, 10).await.unwrap(),
        ["release/2.1", "main", "old"]
    );
    assert_eq!(
        vcs.remote_branches(&root, 2).await.unwrap(),
        ["release/2.1", "main"]
    );
}

#[tokio::test]
async fn a_base_only_on_origin_starts_from_the_remote_branch() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    remote_branch(&root, "release/2.1", "2026-03-01T00:00:00Z");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt/rel");
    vcs.create_worktree(&root, &wt, "trd/rel", "release/2.1")
        .await
        .unwrap();
    assert_eq!(
        git_out(&wt, &["rev-parse", "HEAD"]),
        git_out(&root, &["rev-parse", "refs/remotes/origin/release/2.1"])
    );
}
