use std::path::{Path, PathBuf};
use std::process::Command;

use vett_core::error::PortErrorKind;
use vett_core::ids::ReviewId;
use vett_core::ports::Vcs;
use vett_core::project::RepoSlug;
use vett_vcs_git::GitVcs;
use vett_vcs_git::parse::{
    parse_github_remote, parse_worktree_porcelain, split_remote, ssh_hostname,
};

#[test]
fn parses_github_remotes() {
    let widget = Some(RepoSlug::new("acme", "widget"));
    for url in [
        "https://github.com/acme/widget.git",
        "https://github.com/acme/widget",
        "https://github.com/acme/widget/",
        "git@github.com:acme/widget.git",
        "ssh://git@github.com/acme/widget.git",
        // Credentials or a user name in the URL, as credential helpers and tokens leave them.
        "https://someone@github.com/acme/widget.git",
        "https://someone:ghp_token@github.com/acme/widget",
        "https://www.github.com/acme/widget.git",
        "https://GitHub.com/acme/widget.git",
        // Any SSH user, a port, and the other SSH schemes.
        "org-123@github.com:acme/widget.git",
        "github.com:acme/widget.git",
        "ssh://git@github.com:22/acme/widget.git",
        "git+ssh://git@github.com/acme/widget.git",
        "git://github.com/acme/widget.git",
        "git@github.com:/acme/widget.git",
    ] {
        assert_eq!(parse_github_remote(url), widget, "{url}");
    }
    for url in [
        "https://gitlab.com/acme/widget.git",
        "git@github.com:acme",
        "https://github.com.evil.example/acme/widget.git",
        "https://evil.example/github.com/acme/widget.git",
        "/src/widget",
        "./github.com:acme/widget",
        "file:///github.com/acme/widget",
    ] {
        assert_eq!(parse_github_remote(url), None, "{url}");
    }
}

#[test]
fn splits_remote_addresses_and_marks_ssh() {
    let ssh = split_remote("git@github-work:acme/widget.git").unwrap();
    assert_eq!(
        (ssh.host.as_str(), ssh.path.as_str()),
        ("github-work", "acme/widget.git")
    );
    assert!(ssh.ssh);
    let ssh = split_remote("ssh://git@github-work:2222/acme/widget").unwrap();
    assert_eq!(
        (ssh.host.as_str(), ssh.path.as_str()),
        ("github-work", "acme/widget")
    );
    assert!(ssh.ssh);
    let https = split_remote("https://u@example.com/acme/widget").unwrap();
    assert_eq!(https.host, "example.com");
    assert!(!https.ssh);
}

#[test]
fn reads_the_hostname_ssh_resolves() {
    let out = "user git\nhostname github.com\nport 22\n";
    assert_eq!(ssh_hostname(out), Some("github.com"));
    assert_eq!(ssh_hostname("user git\n"), None);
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
async fn repo_without_any_github_remote_has_no_slug() {
    let (_tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    assert_eq!(GitVcs::new("git").discover(&root).await.unwrap().repo, None);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://gitlab.com/acme/widget.git",
        ],
    );
    assert_eq!(GitVcs::new("git").discover(&root).await.unwrap().repo, None);
}

#[tokio::test]
async fn discover_uses_another_github_remote_when_origin_names_none() {
    let (_tmp, root) = repo();
    git(&root, &["remote", "rename", "origin", "upstream"]);
    let vcs = GitVcs::new("git");
    assert_eq!(vcs.discover(&root).await.unwrap().repo, Some(widget()));

    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "https://gitlab.com/acme/other.git",
        ],
    );
    assert_eq!(vcs.discover(&root).await.unwrap().repo, Some(widget()));

    // Two remotes naming different repositories and no GitHub origin: ambiguous.
    git(
        &root,
        &["remote", "add", "fork", "git@github.com:someone/widget.git"],
    );
    assert_eq!(vcs.discover(&root).await.unwrap().repo, None);
}

#[tokio::test]
async fn discover_reads_the_configured_url_before_insteadof_rewrites() {
    let (_tmp, root) = repo();
    git(
        &root,
        &[
            "config",
            "url.corp-mirror:.insteadOf",
            "https://github.com/",
        ],
    );
    git(
        &root,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/widget.git",
        ],
    );
    assert_eq!(
        GitVcs::new("git").discover(&root).await.unwrap().repo,
        Some(widget())
    );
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

    assert!(!vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    vcs.create_worktree(&root, &wt, "vett/fix-login", "main")
        .await
        .unwrap();
    assert!(
        wt.join("README.md").exists(),
        "parents created, checkout done"
    );
    assert!(vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    assert_eq!(
        git_out(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "vett/fix-login"
    );

    vcs.remove_worktree(&root, &wt, false).await.unwrap();
    assert!(!wt.exists());
    vcs.remove_worktree(&root, &wt, false)
        .await
        .expect("removing a removed worktree is fine");
    vcs.delete_branch(&root, "vett/fix-login").await.unwrap();
    assert!(!vcs.branch_exists(&root, "vett/fix-login").await.unwrap());
    vcs.delete_branch(&root, "vett/fix-login")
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
            .create_worktree(&root, &wt, "vett/x", base)
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid, "{base}: {err:?}");
        assert!(err.hint.is_some(), "{err:?}");
    }
    assert!(!wt.exists());
    assert!(!vcs.branch_exists(&root, "vett/x").await.unwrap());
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
    vcs.create_worktree(&root, &wt, "vett/dirty", "main")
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
async fn removing_missing_worktree_directory_unregisters_it_without_force() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt-gone");
    vcs.create_worktree(&root, &wt, "vett/gone", "main")
        .await
        .unwrap();
    std::fs::remove_dir_all(&wt).unwrap();
    assert!(!wt.exists());

    vcs.remove_worktree(&root, &wt, false).await.unwrap();
    assert!(
        !vcs.list_worktrees(&root)
            .await
            .unwrap()
            .iter()
            .any(|e| e.path == wt)
    );
}

#[tokio::test]
async fn internal_worktree_dir_is_excluded_without_dirtying_main_checkout() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = root.join(".worktrees").join("fix-login");
    vcs.create_worktree(&root, &wt, "vett/fix-login", "main")
        .await
        .unwrap();
    assert!(!vcs.is_dirty(&root).await.unwrap());
    let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("/.worktrees/"), "{exclude}");
}

#[tokio::test]
async fn delete_branch_checked_refuses_unmerged_commits_unless_forced() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt-branch");
    vcs.create_worktree(&root, &wt, "vett/unmerged", "main")
        .await
        .unwrap();
    commit_file(&wt, "work.txt", "wip\n", "Unmerged commit");
    vcs.remove_worktree(&root, &wt, false).await.unwrap();

    assert!(!vcs.is_branch_merged(&root, "vett/unmerged").await.unwrap());
    let err = vcs
        .delete_branch_checked(&root, "vett/unmerged", false)
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict, "{err:?}");
    assert!(err.hint.as_deref().unwrap().contains("--force"));
    assert!(vcs.branch_exists(&root, "vett/unmerged").await.unwrap());

    vcs.delete_branch_checked(&root, "vett/unmerged", true)
        .await
        .unwrap();
    assert!(!vcs.branch_exists(&root, "vett/unmerged").await.unwrap());
}

#[tokio::test]
async fn own_commits_are_those_no_other_branch_has() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt-own");
    vcs.create_worktree(&root, &wt, "vett/own", "main")
        .await
        .unwrap();
    assert!(!vcs.has_own_commits(&root, "vett/own").await.unwrap());
    commit_file(&wt, "work.txt", "wip\n", "Work");
    assert!(vcs.has_own_commits(&root, "vett/own").await.unwrap());
    // Pushed, it is still this branch's work.
    git(
        &root,
        &["update-ref", "refs/remotes/origin/vett/own", "vett/own"],
    );
    assert!(vcs.has_own_commits(&root, "vett/own").await.unwrap());
    // The remote default branch has it: merged there, whatever the local one is at.
    git(
        &root,
        &["update-ref", "refs/remotes/origin/main", "vett/own"],
    );
    assert!(!vcs.has_own_commits(&root, "vett/own").await.unwrap());
    assert!(!vcs.has_own_commits(&root, "no-such").await.unwrap());
}

#[tokio::test]
async fn removal_works_through_a_symlink_or_non_canonical_path() {
    let (tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let wt = base.join("wt");
    vcs.create_worktree(&root, &wt, "vett/sym", "main")
        .await
        .unwrap();

    let link = base.join("link");
    std::os::unix::fs::symlink(&base, &link).unwrap();
    vcs.remove_worktree(&root, &link.join("wt"), false)
        .await
        .unwrap();
    assert!(!wt.exists(), "removed through a symlinked parent");

    vcs.create_worktree(&root, &wt, "vett/dots", "main")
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
    let refs = git_out(
        &root,
        &["for-each-ref", "--format=%(refname)", "refs/vett/"],
    );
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
    vcs.delete_refs(&root, &format!("refs/vett/review/{}/", rid(1)))
        .await
        .unwrap();
    let refs = git_out(
        &root,
        &["for-each-ref", "--format=%(refname)", "refs/vett/"],
    );
    assert_eq!(refs.lines().count(), 2, "{refs}");
    assert!(refs.lines().all(|l| l.contains(&rid(2).to_string())));
    vcs.delete_refs(&root, &format!("refs/vett/review/{}/", rid(1)))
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
async fn fetch_pr_head_resolves_pull_head_commit() {
    let (_tmp, root, head) = repo_with_pull();
    let vcs = GitVcs::new("git");
    assert_eq!(vcs.fetch_pr_head(&root, &widget(), 1).await.unwrap(), head);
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
        vcs.add_detached_worktree(&root, &wt, "refs/vett/pr/99")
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
    std::os::unix::fs::symlink("../outside", root.join(".vett-review")).unwrap();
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
        (".vett-review", "../outside".to_string()),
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
    vcs.create_worktree(&root, &wt, "vett/rel", "release/2.1")
        .await
        .unwrap();
    assert_eq!(
        git_out(&wt, &["rev-parse", "HEAD"]),
        git_out(&root, &["rev-parse", "refs/remotes/origin/release/2.1"])
    );
}

fn commit_file(dir: &Path, name: &str, content: &str, message: &str) {
    if let Some(parent) = Path::new(name).parent() {
        std::fs::create_dir_all(dir.join(parent)).unwrap();
    }
    std::fs::write(dir.join(name), content).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// `repo()` whose GitHub origin is really a local bare repository (via `insteadOf`, so the
/// configured URL still names acme/widget), with `main` pushed to it.
fn repo_with_remote() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let (tmp, root) = repo();
    let bare = root.parent().unwrap().join("remote.git");
    let ok = Command::new("git")
        .args(["init", "-q", "--bare", "-b", "main"])
        .arg(&bare)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let key = format!("url.{}.insteadOf", bare.display());
    git(&root, &["config", &key, "git@github.com:acme/widget.git"]);
    git(&root, &["push", "-q", "origin", "main"]);
    git(&root, &["fetch", "-q", "origin"]);
    (tmp, root, bare)
}

#[tokio::test]
async fn compare_counts_commits_ahead_of_the_remote_base_and_caps_the_diff() {
    let (_tmp, root, _bare) = repo_with_remote();
    let vcs = GitVcs::new("git");
    git(&root, &["checkout", "-q", "-b", "vett/fix"]);
    commit_file(
        &root,
        "src/a.rs",
        &"x\n".repeat(500),
        "Add a\n\nWith a body.",
    );
    commit_file(&root, "src/b.rs", "b\n", "Add b");
    let c = vcs
        .compare(&root, &widget(), "main", "vett/fix", 100_000)
        .await
        .unwrap();
    assert_eq!(c.ahead, 2);
    assert_eq!(c.commits, ["Add a\n\nWith a body.", "Add b"]);
    assert!(c.stat.contains("src/a.rs"), "{}", c.stat);
    assert!(c.diff.contains("+++ b/src/b.rs"));
    assert!(!c.diff_truncated);
    let c = vcs
        .compare(&root, &widget(), "main", "vett/fix", 200)
        .await
        .unwrap();
    assert!(c.diff_truncated && c.diff.len() <= 200);
    // The local main moved on, but the remote-tracking one is the base.
    git(&root, &["checkout", "-q", "main"]);
    commit_file(&root, "local.txt", "l\n", "local only");
    let c = vcs
        .compare(&root, &widget(), "main", "vett/fix", 1000)
        .await
        .unwrap();
    assert_eq!(c.ahead, 2);
    let none = vcs
        .compare(&root, &widget(), "vett/fix", "vett/fix", 1000)
        .await
        .unwrap();
    assert_eq!(none.ahead, 0);
}

#[tokio::test]
async fn compare_reports_missing_branches_and_bad_names() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let e = vcs
        .compare(&root, &widget(), "main", "vett/nope", 10)
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::NotFound);
    let e = vcs
        .compare(&root, &widget(), "nope", "main", 10)
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::NotFound);
    let e = vcs
        .compare(&root, &widget(), "--upload-pack=x", "main", 10)
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::Invalid);
}

#[tokio::test]
async fn push_sets_upstream_and_a_diverged_remote_is_a_conflict_never_forced() {
    let (tmp, root, bare) = repo_with_remote();
    let vcs = GitVcs::new("git");
    git(&root, &["checkout", "-q", "-b", "vett/fix"]);
    commit_file(&root, "f.txt", "1\n", "one");
    assert_eq!(
        vcs.push_branch(&root, &widget(), "vett/fix").await.unwrap(),
        "origin"
    );
    let upstream = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["rev-parse", "--abbrev-ref", "vett/fix@{upstream}"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&upstream.stdout).trim(),
        "origin/vett/fix"
    );
    // Someone else pushes to the branch; the local one diverges.
    let other = tmp.path().join("other");
    let ok = Command::new("git")
        .args(["clone", "-q", "-b", "vett/fix"])
        .arg(&bare)
        .arg(&other)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap()
        .success();
    assert!(ok);
    commit_file(&other, "g.txt", "2\n", "theirs");
    git(&other, &["push", "-q", "origin", "vett/fix"]);
    commit_file(&root, "h.txt", "3\n", "mine");
    let e = vcs
        .push_branch(&root, &widget(), "vett/fix")
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::Conflict, "{e}");
    // The remote still has their commit.
    let log = Command::new("git")
        .arg("-C")
        .arg(&bare)
        .args(["log", "--format=%s", "-1", "vett/fix"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "theirs");
    let e = vcs
        .push_branch(&root, &widget(), "vett/none")
        .await
        .unwrap_err();
    assert_eq!(e.kind, PortErrorKind::NotFound);
}

#[test]
fn push_failures_are_classified() {
    use vett_vcs_git::classify_push_failure;
    let k = |s: &str| classify_push_failure("b", s).kind;
    assert_eq!(
        k("! [rejected]        b -> b (non-fast-forward)\nerror: failed to push some refs"),
        PortErrorKind::Conflict
    );
    assert_eq!(
        k("! [remote rejected] b -> b (pre-receive hook declined)"),
        PortErrorKind::Conflict
    );
    assert_eq!(
        k("fatal: Authentication failed for 'https://github.com/a/b'"),
        PortErrorKind::Auth
    );
    assert_eq!(
        k("fatal: unable to access 'https://github.com/': Could not resolve host"),
        PortErrorKind::Unavailable
    );
    assert_eq!(k("weird"), PortErrorKind::Internal);
}

#[tokio::test]
async fn files_at_reads_the_base_commit_not_the_checkout() {
    let (_tmp, root, _bare) = repo_with_remote();
    let vcs = GitVcs::new("git");
    commit_file(
        &root,
        ".github/pull_request_template.md",
        "base template\n",
        "tpl",
    );
    commit_file(&root, ".github/ISSUE_TEMPLATE/bug.md", "bug\n", "issue tpl");
    commit_file(&root, ".github/ISSUE_TEMPLATE/deep/x.md", "deep\n", "deep");
    commit_file(
        &root,
        ".github/ISSUE_TEMPLATE/big.md",
        &"b".repeat(5000),
        "big",
    );
    git(&root, &["push", "-q", "origin", "main"]);
    // Changed afterwards, only locally and in the working tree.
    commit_file(
        &root,
        ".github/pull_request_template.md",
        "local\n",
        "local",
    );
    std::fs::write(root.join(".github/pull_request_template.md"), "dirty\n").unwrap();
    git(&root, &["fetch", "-q", "origin"]);
    let files = vcs
        .files_at(
            &root,
            &widget(),
            "main",
            &[".github/pull_request_template.md", "missing.md"],
            &[".github/ISSUE_TEMPLATE"],
            1000,
        )
        .await
        .unwrap();
    let got: Vec<(&str, &str)> = files
        .iter()
        .map(|f| (f.path.as_str(), f.content.as_str()))
        .collect();
    assert!(
        got.contains(&(".github/pull_request_template.md", "base template\n")),
        "{got:?}"
    );
    assert!(
        got.contains(&(".github/ISSUE_TEMPLATE/bug.md", "bug\n")),
        "{got:?}"
    );
    assert_eq!(got.len(), 2, "no deep, big or missing files: {got:?}");
    let none = vcs
        .files_at(&root, &widget(), "nope", &["README.md"], &[], 1000)
        .await
        .unwrap();
    assert_eq!(none.len(), 0, "{none:?}");
}

#[tokio::test]
async fn is_dirty_sees_untracked_and_modified_files() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    assert!(!vcs.is_dirty(&root).await.unwrap());
    std::fs::write(root.join("new.txt"), "x\n").unwrap();
    assert!(vcs.is_dirty(&root).await.unwrap());
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "more"]);
    assert!(!vcs.is_dirty(&root).await.unwrap());
    std::fs::write(root.join("README.md"), "changed\n").unwrap();
    assert!(vcs.is_dirty(&root).await.unwrap());
}

#[tokio::test]
async fn unpushed_commits_counts_what_no_remote_has() {
    let (_tmp, root, _) = repo_with_pull();
    let vcs = GitVcs::new("git");
    assert_eq!(vcs.unpushed_commits(&root).await.unwrap(), 0);
    git(&root, &["checkout", "-q", "-b", "local-only"]);
    std::fs::write(root.join("b.txt"), "b\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    std::fs::write(root.join("b.txt"), "bb\n").unwrap();
    git(&root, &["commit", "-q", "-am", "two"]);
    assert_eq!(vcs.unpushed_commits(&root).await.unwrap(), 2);
    git(&root, &["push", "-q", "origin", "local-only"]);
    assert_eq!(vcs.unpushed_commits(&root).await.unwrap(), 0);
}

#[tokio::test]
async fn commits_past_counts_only_what_follows_the_ref() {
    let (_tmp, root, _) = repo_with_pull();
    let vcs = GitVcs::new("git");
    git(&root, &["checkout", "-q", "-b", "pr-head"]);
    commit_file(&root, "pr.txt", "p\n", "From the PR");
    git(&root, &["update-ref", "refs/vett/pr/9/head", "HEAD"]);
    assert_eq!(vcs.unpushed_commits(&root).await.unwrap(), 1);
    assert_eq!(
        vcs.commits_past(&root, "refs/vett/pr/9/head")
            .await
            .unwrap(),
        0
    );
    commit_file(&root, "fix.txt", "f\n", "Reviewer fixup");
    assert_eq!(
        vcs.commits_past(&root, "refs/vett/pr/9/head")
            .await
            .unwrap(),
        1
    );
    assert!(
        vcs.commits_past(&root, "refs/vett/pr/8/head")
            .await
            .is_err()
    );
    assert!(vcs.commits_past(&root, "HEAD~1").await.is_err());
}

#[tokio::test]
async fn merged_since_needs_new_commits_contained_in_the_base() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    let past = vett_core::Timestamp::UNIX_EPOCH;
    let future: vett_core::Timestamp = "2999-01-01T00:00:00Z".parse().unwrap();
    git(&root, &["checkout", "-q", "-b", "vett/fix"]);
    commit_file(&root, "fix.txt", "f\n", "Fix");
    // Not in main yet.
    assert!(
        !vcs.merged_since(&root, &widget(), "main", "vett/fix", past)
            .await
            .unwrap()
    );
    git(&root, &["checkout", "-q", "main"]);
    git(&root, &["merge", "-q", "--ff-only", "vett/fix"]);
    assert!(
        vcs.merged_since(&root, &widget(), "main", "vett/fix", past)
            .await
            .unwrap()
    );
    // Its tip predates the task: nothing was committed for it.
    assert!(
        !vcs.merged_since(&root, &widget(), "main", "vett/fix", future)
            .await
            .unwrap()
    );
    // A missing branch or base is never merged.
    assert!(
        !vcs.merged_since(&root, &widget(), "main", "vett/nope", past)
            .await
            .unwrap()
    );
    assert!(
        !vcs.merged_since(&root, &widget(), "nope", "vett/fix", past)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn local_branches_count_unpushed_and_ahead_commits() {
    let (_tmp, root, _) = repo_with_pull();
    let vcs = GitVcs::new("git");
    let default = "main";
    git(&root, &["branch", "empty"]);
    git(&root, &["checkout", "-q", "-b", "work"]);
    std::fs::write(root.join("w.txt"), "w\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    git(&root, &["checkout", "-q", default]);
    let get = |list: &[vett_core::vcs::LocalBranch], name: &str| {
        let b = list.iter().find(|b| b.name == name).unwrap();
        (b.unpushed, b.ahead)
    };
    let list = vcs.local_branches(&root, default).await.unwrap();
    assert_eq!(get(&list, "empty"), (0, 0));
    assert_eq!(get(&list, "work"), (1, 1));
    git(&root, &["push", "-q", "origin", "work"]);
    let list = vcs.local_branches(&root, default).await.unwrap();
    assert_eq!(get(&list, "work"), (0, 1));
}

#[tokio::test]
async fn worktree_git_status_detects_offline_merges_and_unpushed_commits() {
    let (tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    let vcs = GitVcs::new("git");
    let past = vett_core::Timestamp::UNIX_EPOCH;
    let future: vett_core::Timestamp = "2999-01-01T00:00:00Z".parse().unwrap();

    // Local-only repo (no remotes).
    let wt_empty = tmp.path().join("wt-empty");
    vcs.create_worktree(&root, &wt_empty, "vett/empty", "main")
        .await
        .unwrap();
    let st = vcs
        .worktree_git_status(&root, &wt_empty, "main", Some(future))
        .await
        .unwrap();
    assert!(!st.has_remotes);
    assert_eq!(st.unpushed, 0);
    assert!(!st.merged_into_default);

    // Squash merge in local-only repo.
    let wt_squash = tmp.path().join("wt-squash");
    vcs.create_worktree(&root, &wt_squash, "vett/squash", "main")
        .await
        .unwrap();
    commit_file(&wt_squash, "sq.txt", "hello\n", "Squash feature");
    let st = vcs
        .worktree_git_status(&root, &wt_squash, "main", Some(past))
        .await
        .unwrap();
    assert!(!st.merged_into_default);

    git(&root, &["merge", "--squash", "-q", "vett/squash"]);
    git(&root, &["commit", "-q", "-m", "Squash feature (#1)"]);
    let st = vcs
        .worktree_git_status(&root, &wt_squash, "main", Some(past))
        .await
        .unwrap();
    assert!(st.merged_into_default);

    // Adding a new commit after squash merge makes it unmerged again.
    commit_file(&wt_squash, "sq.txt", "v2\n", "Follow-up");
    let st = vcs
        .worktree_git_status(&root, &wt_squash, "main", Some(past))
        .await
        .unwrap();
    assert!(!st.merged_into_default);

    // Merge commit (`--no-ff`) works even without `since` (`Other` worktree).
    let wt_noff = tmp.path().join("wt-noff");
    vcs.create_worktree(&root, &wt_noff, "feat/noff", "main")
        .await
        .unwrap();
    commit_file(&wt_noff, "noff.txt", "n\n", "No-ff work");
    git(
        &root,
        &[
            "merge",
            "--no-ff",
            "-q",
            "feat/noff",
            "-m",
            "Merge feat/noff",
        ],
    );
    let st = vcs
        .worktree_git_status(&root, &wt_noff, "main", None)
        .await
        .unwrap();
    assert!(st.merged_into_default);

    // Rebase / cherry-pick equivalence.
    let wt_cherry = tmp.path().join("wt-cherry");
    vcs.create_worktree(&root, &wt_cherry, "vett/cherry", "main")
        .await
        .unwrap();
    commit_file(&wt_cherry, "ch.txt", "c\n", "Cherry");
    git(&root, &["cherry-pick", "vett/cherry"]);
    let st = vcs
        .worktree_git_status(&root, &wt_cherry, "main", Some(past))
        .await
        .unwrap();
    assert!(st.merged_into_default);
}

#[tokio::test]
async fn worktree_git_status_counts_unpushed_when_remotes_exist() {
    let (tmp, root, _remote) = repo_with_pull();
    let vcs = GitVcs::new("git");
    let past = vett_core::Timestamp::UNIX_EPOCH;

    let wt = tmp.path().join("wt-pushed");
    vcs.create_worktree(&root, &wt, "vett/pushed", "main")
        .await
        .unwrap();
    commit_file(&wt, "p.txt", "p\n", "Pushed work");

    let st = vcs
        .worktree_git_status(&root, &wt, "main", Some(past))
        .await
        .unwrap();
    assert!(st.has_remotes);
    assert_eq!(st.unpushed, 1);
    assert!(!st.merged_into_default);

    git(&wt, &["push", "-q", "origin", "vett/pushed"]);
    let st = vcs
        .worktree_git_status(&root, &wt, "main", Some(past))
        .await
        .unwrap();
    assert!(st.has_remotes);
    assert_eq!(st.unpushed, 0);
    assert!(!st.merged_into_default);
}

#[tokio::test]
async fn worktree_git_status_does_not_call_an_empty_branch_merged() {
    let (tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    let vcs = GitVcs::new("git");
    let future: vett_core::Timestamp = "2999-01-01T00:00:00Z".parse().unwrap();

    // A fresh branch with no commits of its own.
    let wt_fresh = tmp.path().join("wt-fresh");
    vcs.create_worktree(&root, &wt_fresh, "vett/fresh", "main")
        .await
        .unwrap();
    // Meanwhile another pull request is merged into main with a merge commit.
    git(&root, &["switch", "-q", "-c", "feat/other"]);
    commit_file(&root, "other.txt", "o\n", "Other work");
    git(&root, &["switch", "-q", "main"]);
    git(
        &root,
        &[
            "merge",
            "--no-ff",
            "-q",
            "feat/other",
            "-m",
            "Merge feat/other",
        ],
    );

    for since in [None, Some(future)] {
        let st = vcs
            .worktree_git_status(&root, &wt_fresh, "main", since)
            .await
            .unwrap();
        assert!(!st.merged_into_default, "since {since:?}");
    }
}

#[tokio::test]
async fn worktree_git_status_squash_check_writes_no_objects() {
    let (tmp, root) = repo();
    git(&root, &["remote", "remove", "origin"]);
    let vcs = GitVcs::new("git");
    let past = vett_core::Timestamp::UNIX_EPOCH;

    let wt = tmp.path().join("wt-sq");
    vcs.create_worktree(&root, &wt, "vett/sq", "main")
        .await
        .unwrap();
    commit_file(&wt, "sq.txt", "hello\n", "Squash feature");
    git(&root, &["merge", "--squash", "-q", "vett/sq"]);
    git(&root, &["commit", "-q", "-m", "Squash feature (#1)"]);
    // Main moves on in another file, so the merged tree differs from both inputs.
    commit_file(&root, "later.txt", "l\n", "Later work");

    let objects = || {
        let out = std::process::Command::new("git")
            .args(["count-objects", "-v"])
            .current_dir(&root)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let before = objects();
    let st = vcs
        .worktree_git_status(&root, &wt, "main", Some(past))
        .await
        .unwrap();
    assert!(st.merged_into_default);
    assert_eq!(objects(), before);
}

#[tokio::test]
async fn a_fetched_branch_starts_a_worktree_that_pushes_back_to_it() {
    let (tmp, root, head) = repo_with_pull();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    git(&base.join("seed"), &["push", "-q", "origin", "feature"]);
    let vcs = GitVcs::new("git");
    let (tracking, sha) = vcs.fetch_branch(&root, &widget(), "feature").await.unwrap();
    assert_eq!(tracking, "refs/remotes/origin/feature");
    assert_eq!(sha, head);

    let wt = base.join("wt");
    vcs.create_worktree(&root, &wt, "feature", &tracking)
        .await
        .unwrap();
    let upstream = git_out(&wt, &["rev-parse", "--abbrev-ref", "@{upstream}"]);
    assert_eq!(upstream.trim(), "origin/feature");
    std::fs::write(wt.join("b.txt"), "fix\n").unwrap();
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-q", "-m", "fix"]);
    git(&wt, &["push", "-q"]);
    let local = git_out(&wt, &["rev-parse", "HEAD"]);
    let remote = git_out(&base.join("origin.git"), &["rev-parse", "feature"]);
    assert_eq!(local, remote);

    let err = vcs
        .fetch_branch(&root, &widget(), "no-such-branch")
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound, "{err:?}");
    for bad in ["-x", "", "a:b"] {
        let err = vcs.fetch_branch(&root, &widget(), bad).await.unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid, "{bad:?}");
    }
}

#[tokio::test]
async fn detached_worktree_runs_no_hooks_of_the_checked_out_revision() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, root) = repo();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let marker = base.join("hook-ran");
    // A relative `core.hooksPath` (husky and the like) is resolved inside the new worktree,
    // so the hooks that run are the ones tracked by the revision being checked out.
    std::fs::create_dir(root.join(".githooks")).unwrap();
    let hook = root.join(".githooks/post-checkout");
    std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "hooks"]);
    let head = git_out(&root, &["rev-parse", "HEAD"]).trim().to_string();
    git(&root, &["config", "core.hooksPath", ".githooks"]);

    let wt = base.join("wt");
    GitVcs::new("git")
        .add_detached_worktree(&root, &wt, &head)
        .await
        .unwrap();
    assert!(wt.join(".githooks/post-checkout").exists());
    assert!(!marker.exists(), "a tracked hook of the checkout ran");
}

#[tokio::test]
async fn counts_the_commits_only_a_detached_checkout_has() {
    let (tmp, root) = repo();
    let wt = std::fs::canonicalize(tmp.path()).unwrap().join("wt");
    let vcs = GitVcs::new("git");
    let head = git_out(&root, &["rev-parse", "HEAD"]).trim().to_string();
    vcs.add_detached_worktree(&root, &wt, &head).await.unwrap();
    assert_eq!(vcs.unreferenced_commits(&root, &head).await.unwrap(), 0);
    git(&wt, &["commit", "-q", "--allow-empty", "-m", "only here"]);
    let own = git_out(&wt, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(vcs.unreferenced_commits(&root, &own).await.unwrap(), 1);
    git(&root, &["update-ref", "refs/vett/pr/1/head", &own]);
    assert_eq!(vcs.unreferenced_commits(&root, &own).await.unwrap(), 0);
}

#[tokio::test]
async fn snapshots_see_uncommitted_and_new_files_and_leave_the_index_alone() {
    let (_tmp, root) = repo();
    let vcs = GitVcs::new("git");
    std::fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    std::fs::write(root.join("staged.txt"), "staged\n").unwrap();
    git(&root, &["add", "staged.txt"]);
    let status = || {
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&root)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let staged = status();
    let before = vcs.snapshot(&root).await.unwrap();
    assert_eq!(vcs.snapshot(&root).await.unwrap(), before);
    assert_eq!(status(), staged);

    std::fs::write(root.join("README.md"), "changed\n").unwrap();
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    std::fs::write(root.join("ignored"), "x\n").unwrap();
    git(&root, &["add", "README.md"]);
    git(&root, &["commit", "-q", "-m", "a step may commit"]);
    let after = vcs.snapshot(&root).await.unwrap();
    let all = vcs.changes(&root, &before, &after, 10_000).await.unwrap();
    assert!(
        all.diff.contains("+changed") && all.diff.contains("+new"),
        "{}",
        all.diff
    );
    assert!(
        !all.diff.contains("staged") && !all.diff.contains("ignored"),
        "{}",
        all.diff
    );
    assert!(all.stat.contains("2 files changed") && !all.truncated);
    assert!(
        vcs.changes(&root, &before, &after, 10)
            .await
            .unwrap()
            .truncated
    );
    assert!(vcs.changes(&root, "--output=x", &after, 10).await.is_err());
}
