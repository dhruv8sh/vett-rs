use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use trd_core::error::PortErrorKind;
use trd_core::forge::{ItemState, ListQuery, StateFilter};
use trd_core::ports::Forge;
use trd_core::project::RepoSlug;
use trd_forge_gh::GhForge;
use trd_forge_gh::args::{issue_list_args, pr_list_args};
use trd_forge_gh::parse::{classify_failure, parse_issues, parse_prs};

fn repo() -> RepoSlug {
    RepoSlug::new("acme", "widget")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn q(state: StateFilter, mine: bool) -> ListQuery {
    ListQuery {
        state,
        mine,
        limit: 25,
    }
}

#[test]
fn open_pr_args() {
    let args = pr_list_args(&repo(), &q(StateFilter::Open, true));
    assert_eq!(
        args,
        [
            "pr",
            "list",
            "--repo",
            "acme/widget",
            "--limit",
            "25",
            "--json",
            "number,title,author,state,isDraft,url,headRefName,updatedAt",
            "--state",
            "open",
            "--author",
            "@me",
        ]
    );
}

#[test]
fn closed_pr_args_use_search() {
    let args = pr_list_args(&repo(), &q(StateFilter::Closed, false));
    let tail: Vec<&str> = args[8..].iter().map(String::as_str).collect();
    assert_eq!(
        tail,
        ["--state", "all", "--search", "is:closed sort:updated-desc"]
    );
}

#[test]
fn issue_args() {
    let args = issue_list_args(&repo(), &q(StateFilter::Closed, true));
    let tail: Vec<&str> = args[8..].iter().map(String::as_str).collect();
    assert_eq!(tail, ["--state", "closed", "--assignee", "@me"]);
    assert_eq!(args[..2], ["issue", "list"]);
}

#[test]
fn parses_prs_including_ghost_author_and_unicode() {
    let prs = parse_prs(
        &repo(),
        &std::fs::read_to_string(fixture("pr_list.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].number, 12);
    assert!(prs[0].is_draft);
    assert_eq!(prs[0].author, "octocat");
    assert_eq!(prs[0].repo, repo());
    assert_eq!(prs[1].author, "ghost");
    assert_eq!(prs[1].state, ItemState::Merged);
    assert_eq!(prs[1].title, "Fix 🐛 in parser");
}

#[test]
fn parses_issues() {
    let issues = parse_issues(
        &repo(),
        &std::fs::read_to_string(fixture("issue_list.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(issues[0].assignees, ["octocat"]);
    assert_eq!(issues[0].labels, ["bug"]);
    assert_eq!(issues[1].state, ItemState::Closed);
}

#[test]
fn garbage_output_is_internal() {
    assert_eq!(
        parse_prs(&repo(), "not json").unwrap_err().kind,
        PortErrorKind::Internal
    );
}

#[test]
fn classifies_failures() {
    let cases = [
        (
            "To get started with GitHub CLI, please run:  gh auth login",
            PortErrorKind::Auth,
        ),
        (
            "GraphQL: Could not resolve to a Repository with the name 'acme/nope'.",
            PortErrorKind::NotFound,
        ),
        (
            "API rate limit exceeded for user",
            PortErrorKind::RateLimited,
        ),
        (
            "error connecting to api.github.com: could not resolve host",
            PortErrorKind::Unavailable,
        ),
        ("something odd", PortErrorKind::Internal),
    ];
    for (stderr, kind) in cases {
        assert_eq!(classify_failure(stderr).kind, kind, "{stderr}");
    }
    assert_eq!(
        classify_failure("gh auth login").hint.as_deref(),
        Some("run `gh auth login`")
    );
}

/// Writes the script to a temp name, closes it, sets the mode, then renames it into
/// place. Writing `gh` directly and executing it right away can fail with ETXTBSY on
/// Linux when another test thread forks while the write handle is still open.
fn fake_gh(dir: &Path, body: &str) -> PathBuf {
    let tmp = dir.join("gh.tmp");
    let path = dir.join("gh");
    std::fs::write(&tmp, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(&tmp, &path).unwrap();
    path
}

#[tokio::test]
async fn runs_gh_and_parses_output() {
    let dir = tempfile::tempdir().unwrap();
    let args_file = dir.path().join("args");
    let gh = fake_gh(
        dir.path(),
        &format!(
            "printf '%s\\n' \"$@\" > '{}'\ncat '{}'",
            args_file.display(),
            fixture("pr_list.json").display()
        ),
    );
    let prs = GhForge::new(gh)
        .list_prs(&repo(), &q(StateFilter::Open, false))
        .await
        .unwrap();
    assert_eq!(prs.len(), 2);
    let recorded = std::fs::read_to_string(args_file).unwrap();
    assert!(
        recorded.starts_with("pr\nlist\n--repo\nacme/widget\n"),
        "{recorded}"
    );
}

#[tokio::test]
async fn gh_failure_is_classified() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(
        dir.path(),
        "echo 'run gh auth login to authenticate' >&2\nexit 4",
    );
    let err = GhForge::new(gh)
        .list_issues(&repo(), &q(StateFilter::Open, false))
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Auth);
}

#[tokio::test]
async fn missing_gh_has_install_hint() {
    let err = GhForge::new("/nonexistent/gh")
        .current_user()
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Missing);
    assert!(err.hint.unwrap().contains("cli.github.com"));
}

#[tokio::test]
async fn current_user_trims_output() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(dir.path(), "echo octocat");
    assert_eq!(GhForge::new(gh).current_user().await.unwrap(), "octocat");
}
