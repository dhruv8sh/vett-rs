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
            "number,title,author,state,isDraft,url,headRefName,baseRefName,milestone,labels,updatedAt",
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
    assert_eq!(prs[0].milestone.as_deref(), Some("v2.1"));
    assert_eq!(prs[0].labels, ["bug", "wip"]);
    assert_eq!(prs[1].milestone, None);
    assert_eq!(prs[1].labels.len(), 0);
    assert_eq!(prs[0].base_ref, "develop");
    assert_eq!(prs[1].base_ref, "", "an absent base is empty");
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
    assert_eq!(issues[0].milestone.as_deref(), Some("v2.1"));
    assert_eq!(issues[1].milestone, None);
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
/// place. Executing it right away can still fail with ETXTBSY on Linux while another test
/// thread's fork holds the inherited write handle; `trd_proc` retries the spawn then.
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

mod reviews {
    use trd_core::review::{PostComment, PostReview, Side, Verdict};
    use trd_forge_gh::args::{
        post_review_args, post_review_body, pr_head_args, pull_info_args, review_requests_args,
    };
    use trd_forge_gh::parse::{
        parse_pr_head, parse_pull_info, parse_review_requests, parse_review_url,
    };

    use super::*;

    fn review() -> PostReview {
        PostReview {
            commit_id: "abc123".into(),
            event: Verdict::RequestChanges,
            body: "Two \"problems\"\nand a 🐛".into(),
            comments: vec![
                PostComment {
                    path: "src/a.rs".into(),
                    line: 3,
                    side: Side::Right,
                    body: "nit".into(),
                },
                PostComment {
                    path: "src/b.rs".into(),
                    line: 9,
                    side: Side::Left,
                    body: "old".into(),
                },
            ],
        }
    }

    #[test]
    fn review_request_args() {
        assert_eq!(
            review_requests_args(&repo()),
            [
                "pr",
                "list",
                "--repo",
                "acme/widget",
                "--limit",
                "100",
                "--json",
                "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft,milestone,labels",
                "--state",
                "open",
                "--search",
                "review-requested:@me",
            ]
        );
    }

    #[test]
    fn view_args() {
        assert_eq!(
            pull_info_args(&repo(), 31),
            [
                "pr",
                "view",
                "31",
                "--repo",
                "acme/widget",
                "--json",
                "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft,milestone,labels",
            ]
        );
        assert_eq!(
            pr_head_args(&repo(), 31),
            [
                "pr",
                "view",
                "31",
                "--repo",
                "acme/widget",
                "--json",
                "headRefOid"
            ]
        );
    }

    #[test]
    fn post_args_and_body() {
        assert_eq!(
            post_review_args(&repo(), 31),
            [
                "api",
                "repos/acme/widget/pulls/31/reviews",
                "--method",
                "POST",
                "--input",
                "-"
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&post_review_body(&review())).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "commit_id": "abc123",
                "event": "REQUEST_CHANGES",
                "body": "Two \"problems\"\nand a 🐛",
                "comments": [
                    {"path": "src/a.rs", "line": 3, "side": "RIGHT", "body": "nit"},
                    {"path": "src/b.rs", "line": 9, "side": "LEFT", "body": "old"},
                ],
            })
        );
    }

    #[test]
    fn parses_review_requests() {
        let json = std::fs::read_to_string(fixture("review_requests.json")).unwrap();
        let requests = parse_review_requests(&repo(), &json).unwrap();
        assert_eq!(requests.len(), 2);
        let first = &requests[0];
        assert_eq!(first.number, 31);
        assert_eq!(first.author, "octocat");
        assert_eq!(first.base_ref, "main");
        assert_eq!(first.head_ref, "feature/retry");
        assert_eq!(first.head_sha, "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(first.updated_at.to_string(), "2026-11-20T10:30:00Z");
        assert!(!first.is_draft);
        assert_eq!(first.milestone.as_deref(), Some("v2.1"));
        assert_eq!(first.labels, ["bug"]);
        assert_eq!(requests[1].milestone, None);
        assert_eq!(requests[1].labels.len(), 0);
        assert_eq!(requests[1].author, "ghost");
        assert!(requests[1].is_draft);
        assert_eq!(requests[1].base_ref, "release/1.x");
        assert_eq!(
            parse_review_requests(&repo(), "nope").unwrap_err().kind,
            PortErrorKind::Internal
        );
    }

    #[test]
    fn parses_single_pull_and_head_and_review_url() {
        let json = std::fs::read_to_string(fixture("review_requests.json")).unwrap();
        let one = serde_json::to_string(
            &serde_json::from_str::<Vec<serde_json::Value>>(&json).unwrap()[0],
        )
        .unwrap();
        let info = parse_pull_info(&repo(), &one).unwrap();
        assert_eq!((info.number, info.repo), (31, repo()));
        assert_eq!(
            parse_pr_head(r#"{"headRefOid":"deadbeef"}"#).unwrap(),
            "deadbeef"
        );
        assert_eq!(
            parse_review_url(r#"{"id":1,"html_url":"https://github.com/acme/widget/pull/31#pullrequestreview-1"}"#)
                .unwrap(),
            "https://github.com/acme/widget/pull/31#pullrequestreview-1"
        );
        assert!(parse_review_url("{}").is_err());
    }

    #[tokio::test]
    async fn post_review_sends_the_body_on_stdin_and_returns_the_url() {
        let dir = tempfile::tempdir().unwrap();
        let args_file = dir.path().join("args");
        let stdin_file = dir.path().join("stdin");
        let gh = fake_gh(
            dir.path(),
            &format!(
                "printf '%s\\n' \"$@\" > '{}'\ncat > '{}'\necho '{{\"html_url\":\"https://github.com/acme/widget/pull/31#pullrequestreview-9\"}}'",
                args_file.display(),
                stdin_file.display()
            ),
        );
        let url = GhForge::new(gh)
            .post_review(&repo(), 31, &review())
            .await
            .unwrap();
        assert_eq!(
            url,
            "https://github.com/acme/widget/pull/31#pullrequestreview-9"
        );
        let args = std::fs::read_to_string(args_file).unwrap();
        assert!(args.contains("--input\n-\n"), "{args}");
        let sent = std::fs::read_to_string(stdin_file).unwrap();
        assert_eq!(sent, post_review_body(&review()));
    }

    #[tokio::test]
    async fn review_requests_and_pr_head_run_gh() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            dir.path(),
            &format!("cat '{}'", fixture("review_requests.json").display()),
        );
        let forge = GhForge::new(gh);
        assert_eq!(forge.review_requests(&repo()).await.unwrap().len(), 2);
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(dir.path(), "echo '{\"headRefOid\":\"cafe\"}'");
        assert_eq!(GhForge::new(gh).pr_head(&repo(), 1).await.unwrap(), "cafe");
    }

    #[test]
    fn http_422_is_invalid_with_githubs_explanation() {
        let stdout = r#"{"message":"Unprocessable Entity","errors":["Line must be part of the diff",{"message":"path is invalid"}]}"#;
        let err = trd_forge_gh::parse::classify_output_failure(
            "gh: Validation Failed (HTTP 422)",
            stdout,
        );
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(
            err.message.contains("Line must be part of the diff"),
            "{err:?}"
        );
        assert!(err.message.contains("path is invalid"), "{err:?}");
        // Without a body it still says why it failed.
        let err =
            trd_forge_gh::parse::classify_output_failure("gh: Validation Failed (HTTP 422)", "");
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(err.message.contains("HTTP 422"), "{err:?}");
    }

    #[tokio::test]
    async fn post_422_is_invalid_and_definite() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            dir.path(),
            "echo '{\"message\":\"Validation Failed\",\"errors\":[\"Line must be part of the diff\"]}'\necho 'gh: Validation Failed (HTTP 422)' >&2\nexit 1",
        );
        let err = GhForge::new(gh)
            .post_review(&repo(), 31, &review())
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(
            err.message.contains("Line must be part of the diff"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn a_timed_out_post_may_already_be_posted() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(dir.path(), "cat > /dev/null\nsleep 5");
        let err = GhForge::new(gh)
            .with_post_timeout(std::time::Duration::from_millis(200))
            .post_review(&repo(), 31, &review())
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Unavailable);
        assert!(err.message.contains("may already be posted"), "{err:?}");
        assert!(err.hint.unwrap().contains("github.com/acme/widget/pull/31"),);
    }

    #[tokio::test]
    async fn post_failures_that_may_have_reached_github_are_flagged() {
        for (stderr, ambiguous) in [
            ("gh: Bad Gateway (HTTP 502)", true),
            ("read tcp: connection reset by peer", true),
            ("gh: Not Found (HTTP 404)", false),
            ("gh: Forbidden (HTTP 403)", false),
            ("could not resolve host", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let gh = fake_gh(
                dir.path(),
                &format!("cat > /dev/null\necho '{stderr}' >&2\nexit 1"),
            );
            let err = GhForge::new(gh)
                .post_review(&repo(), 31, &review())
                .await
                .unwrap_err();
            assert_eq!(
                err.message.contains("may already be posted"),
                ambiguous,
                "{stderr}: {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn an_unreadable_success_response_may_already_be_posted() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(dir.path(), "cat > /dev/null\necho 'not json'");
        let err = GhForge::new(gh)
            .post_review(&repo(), 31, &review())
            .await
            .unwrap_err();
        assert!(err.message.contains("may already be posted"), "{err:?}");
    }
}

mod milestones_and_labels {
    use trd_core::forge::{ItemKind, LabelEdit, MilestoneState};
    use trd_forge_gh::args::{
        LINKED_PRS_QUERY, PROJECT_ITEMS_BATCH, edit_labels_args, issue_args, labels_args,
        milestone_items_args, milestone_linked_prs_args, milestones_args, project_items_args,
        project_items_query, set_milestone_args,
    };
    use trd_forge_gh::parse::{
        parse_issue, parse_labels, parse_linked_prs, parse_milestone_items, parse_milestones,
        parse_project_items,
    };

    use super::*;

    fn read(name: &str) -> String {
        std::fs::read_to_string(fixture(name)).unwrap()
    }

    #[test]
    fn milestone_list_args() {
        assert_eq!(
            milestones_args(&repo()),
            ["api", "repos/acme/widget/milestones?state=all&per_page=100"]
        );
        assert_eq!(
            milestone_items_args(&repo(), 3),
            [
                "api",
                "repos/acme/widget/issues?milestone=3&state=all&per_page=100",
                "--paginate",
                "--slurp",
            ]
        );
    }

    #[test]
    fn linked_prs_args_are_one_paginated_graphql_query() {
        let args = milestone_linked_prs_args(&repo(), 3);
        assert_eq!(
            args,
            [
                "api",
                "graphql",
                "--paginate",
                "--slurp",
                "-f",
                &format!("query={LINKED_PRS_QUERY}"),
                "-f",
                "owner=acme",
                "-f",
                "name=widget",
                "-F",
                "number=3",
            ]
        );
        for part in [
            "$endCursor: String",
            "pageInfo { hasNextPage endCursor }",
            "milestone(number: $number)",
            "closedByPullRequestsReferences(first: 20, includeClosedPrs: true)",
            "author { login }",
            "baseRefName",
        ] {
            assert!(LINKED_PRS_QUERY.contains(part), "{part}");
        }
    }

    #[test]
    fn parses_linked_prs_across_pages() {
        let linked = parse_linked_prs(&read("milestone_linked_prs.json")).unwrap();
        assert_eq!(linked.len(), 2, "issues without PRs are left out");
        let prs = &linked[&40];
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].number, 41);
        assert_eq!(prs[0].title, "Fix crash");
        assert_eq!(prs[0].state, ItemState::Merged);
        assert_eq!(prs[0].author, "octocat");
        assert_eq!(prs[0].url, "https://github.com/acme/widget/pull/41");
        assert_eq!(prs[1].state, ItemState::Open);
        assert_eq!(prs[1].author, "ghost");
        assert_eq!(prs[0].base_ref, "release/2.1");
        assert_eq!(prs[1].base_ref, "");
        assert_eq!(linked[&44][0].state, ItemState::Closed);
        let missing = r#"[{"data": {"repository": {"milestone": null}}}]"#;
        assert_eq!(
            parse_linked_prs(missing).unwrap_err().kind,
            PortErrorKind::NotFound
        );
        assert!(parse_linked_prs("{}").is_err());
    }

    #[test]
    fn label_list_args() {
        assert_eq!(
            labels_args(&repo()),
            [
                "label",
                "list",
                "--repo",
                "acme/widget",
                "--json",
                "name,color,description",
                "--limit",
                "500",
            ]
        );
    }

    #[test]
    fn edit_args_pick_issue_or_pr_and_set_or_remove() {
        assert_eq!(
            set_milestone_args(&repo(), ItemKind::Issue, 1613, Some("v2.1")),
            [
                "issue",
                "edit",
                "1613",
                "--repo",
                "acme/widget",
                "--milestone",
                "v2.1"
            ]
        );
        assert_eq!(
            set_milestone_args(&repo(), ItemKind::Pr, 7, None),
            [
                "pr",
                "edit",
                "7",
                "--repo",
                "acme/widget",
                "--remove-milestone"
            ]
        );
        let edit = LabelEdit {
            add: vec!["bug".into(), "good first issue".into()],
            remove: vec!["wip".into()],
        };
        assert_eq!(
            edit_labels_args(&repo(), ItemKind::Pr, 7, &edit),
            [
                "pr",
                "edit",
                "7",
                "--repo",
                "acme/widget",
                "--add-label",
                "bug",
                "--add-label",
                "good first issue",
                "--remove-label",
                "wip",
            ]
        );
    }

    #[test]
    fn parses_milestones() {
        let ms = parse_milestones(&repo(), &read("milestones.json")).unwrap();
        assert_eq!(ms.len(), 2);
        assert_eq!(ms[0].number, 3);
        assert_eq!(ms[0].title, "v2.1");
        assert_eq!(ms[0].description, "Next 🚀 release");
        assert_eq!(ms[0].state, MilestoneState::Open);
        assert_eq!(
            ms[0].due_on.map(|t| t.to_string()).as_deref(),
            Some("2026-12-15T08:00:00Z")
        );
        assert_eq!((ms[0].open_issues, ms[0].closed_issues), (3, 1));
        assert_eq!(ms[0].percent_complete(), 25);
        assert_eq!(ms[0].url, "https://github.com/acme/widget/milestone/3");
        assert_eq!(ms[1].state, MilestoneState::Closed);
        assert_eq!(ms[1].due_on, None);
        assert_eq!(ms[1].description, "");
        assert_eq!(ms[1].percent_complete(), 0);
        assert!(parse_milestones(&repo(), "{}").is_err());
    }

    #[test]
    fn parses_one_issue_and_refuses_a_pull_request() {
        let issue = r#"{"number": 40, "title": "Crash", "user": {"login": "octocat"}, "state": "open",
            "html_url": "https://github.com/acme/widget/issues/40", "labels": [{"name": "bug"}],
            "milestone": {"title": "v2.1"}, "updated_at": "2026-11-18T08:30:00Z", "body": "Boom"}"#;
        let item = parse_issue(&repo(), issue).unwrap();
        assert_eq!(item.number, 40);
        assert_eq!(item.body, "Boom");
        assert_eq!(item.milestone.as_deref(), Some("v2.1"));
        let pr = issue.replace(r#""body": "Boom""#, r#""body": null, "pull_request": {}"#);
        assert_eq!(
            parse_issue(&repo(), &pr).unwrap_err().kind,
            PortErrorKind::Invalid
        );
        assert_eq!(
            issue_args(&repo(), 40),
            ["api", "repos/acme/widget/issues/40"]
        );
    }

    #[test]
    fn parses_milestone_items_across_pages_without_the_prs() {
        let items = parse_milestone_items(&repo(), &read("milestone_items.json")).unwrap();
        // The fixture holds issues #40 and #43 and pull requests #41 and #42: the PRs
        // (marked by `pull_request`) are excluded.
        let numbers: Vec<u64> = items.iter().map(|i| i.number).collect();
        assert_eq!(numbers, [40, 43]);
        assert!(items.iter().all(|i| i.kind == ItemKind::Issue));
        assert_eq!(items[0].state, ItemState::Open);
        assert_eq!(items[0].labels, ["bug"]);
        assert_eq!(items[0].milestone.as_deref(), Some("v2.1"));
        assert_eq!(items[0].body, "It crashes when started.");
        assert_eq!(items[0].linked_prs, []);
        assert_eq!(items[1].body, "");
        assert_eq!(items[1].state, ItemState::Closed);
        assert_eq!(items[1].author, "ghost");
        assert_eq!(items[1].url, "https://github.com/acme/widget/issues/43");
    }

    #[test]
    fn parses_labels() {
        let labels = parse_labels(&repo(), &read("labels.json")).unwrap();
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].name, "bug");
        assert_eq!(labels[0].color, "d73a4a");
        assert_eq!(labels[0].description, "Something isn't working");
        assert_eq!(labels[2].description, "");
        assert_eq!(labels[0].repo, repo());
    }

    #[tokio::test]
    async fn runs_gh_for_each_call() {
        let dir = tempfile::tempdir().unwrap();
        let args_file = dir.path().join("args");
        let script = format!(
            "printf '%s\\n' \"$@\" > '{args}'\ncase \"$1 $2\" in\n  'label list') cat '{labels}' ;;\n  api*) case \"$2\" in graphql) cat '{linked}' ;; *milestones*) cat '{ms}' ;; *) cat '{items}' ;; esac ;;\n  *) : ;;\nesac",
            args = args_file.display(),
            labels = fixture("labels.json").display(),
            ms = fixture("milestones.json").display(),
            items = fixture("milestone_items.json").display(),
            linked = fixture("milestone_linked_prs.json").display(),
        );
        let forge = GhForge::new(fake_gh(dir.path(), &script));
        assert_eq!(forge.list_milestones(&repo()).await.unwrap().len(), 2);
        assert_eq!(forge.milestone_items(&repo(), 3).await.unwrap().len(), 2);
        assert_eq!(
            forge.milestone_linked_prs(&repo(), 3).await.unwrap()[&40].len(),
            2
        );
        assert_eq!(forge.list_labels(&repo()).await.unwrap().len(), 3);
        forge
            .set_milestone(&repo(), ItemKind::Issue, 5, None)
            .await
            .unwrap();
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded,
            "issue\nedit\n5\n--repo\nacme/widget\n--remove-milestone\n"
        );
        let edit = LabelEdit {
            add: vec!["bug".into()],
            remove: vec![],
        };
        forge
            .edit_labels(&repo(), ItemKind::Pr, 6, &edit)
            .await
            .unwrap();
        let recorded = std::fs::read_to_string(&args_file).unwrap();
        assert_eq!(
            recorded,
            "pr\nedit\n6\n--repo\nacme/widget\n--add-label\nbug\n"
        );
    }

    #[test]
    fn project_items_args_are_one_aliased_graphql_query() {
        let args = project_items_args(&repo(), &[40, 41]);
        assert_eq!(
            args,
            [
                "api",
                "graphql",
                "-f",
                &format!("query={}", project_items_query(&[40, 41])),
                "-f",
                "owner=acme",
                "-f",
                "name=widget",
            ]
        );
        let query = project_items_query(&[40, 41]);
        for part in [
            "repository(owner: $owner, name: $name)",
            "i40: issueOrPullRequest(number: 40) { ...B }",
            "i41: issueOrPullRequest(number: 41) { ...B }",
            "... on Issue { projectItems(first: 10)",
            "... on PullRequest { projectItems(first: 10)",
            "project { title number }",
            "fieldValueByName(name: \"Status\")",
            "... on ProjectV2ItemFieldSingleSelectValue { name color }",
        ] {
            assert!(query.contains(part), "{part}: {query}");
        }
    }

    #[test]
    fn parses_project_items_with_none_several_and_empty_status() {
        let found = parse_project_items(&read("project_items.json")).unwrap();
        // On no project (#43) or no item (#50): absent.
        let mut numbers: Vec<u64> = found.keys().copied().collect();
        numbers.sort_unstable();
        assert_eq!(numbers, [40, 41, 44]);
        assert_eq!(found[&40].len(), 1);
        assert_eq!(found[&40][0].project_title, "Widget Roadmap");
        assert_eq!(found[&40][0].project_number, 3);
        assert_eq!(
            found[&40][0].status,
            Some(("In Progress".to_string(), "YELLOW".to_string()))
        );
        // Several projects, in GitHub's order; the first has no Status value.
        let projects: Vec<(u64, Option<&str>)> = found[&41]
            .iter()
            .map(|p| (p.project_number, p.status.as_ref().map(|s| s.0.as_str())))
            .collect();
        assert_eq!(
            projects,
            [(1, None), (3, Some("In Review")), (7, Some("Done"))]
        );
        assert_eq!(found[&44][0].status, None);
    }

    #[test]
    fn project_items_of_a_missing_repository_are_not_found() {
        let err = parse_project_items(r#"{"data": {"repository": null}}"#).unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
    }

    #[tokio::test]
    async fn project_items_are_fetched_in_batches() {
        let dir = tempfile::tempdir().unwrap();
        let calls = dir.path().join("calls");
        let script = format!(
            "echo x >> '{calls}'\ncat '{items}'",
            calls = calls.display(),
            items = fixture("project_items.json").display(),
        );
        let forge = GhForge::new(fake_gh(dir.path(), &script));
        let numbers: Vec<u64> = (1..=u64::try_from(PROJECT_ITEMS_BATCH).unwrap() + 1).collect();
        let found = forge.project_items(&repo(), &numbers).await.unwrap();
        assert_eq!(found[&41].len(), 3);
        let runs = std::fs::read_to_string(&calls).unwrap();
        assert_eq!(
            runs.lines().count(),
            2,
            "one query per batch of {PROJECT_ITEMS_BATCH}"
        );
    }

    #[tokio::test]
    async fn label_names_with_commas_are_refused_before_gh_runs() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let gh = fake_gh(dir.path(), &format!("touch '{}'", marker.display()));
        let edit = LabelEdit {
            add: vec!["a,b".into()],
            remove: vec![],
        };
        let err = GhForge::new(gh)
            .edit_labels(&repo(), ItemKind::Issue, 1, &edit)
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn edit_failures_are_classified() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            dir.path(),
            "echo \"GraphQL: Could not resolve to a Repository with the name 'acme/widget'.\" >&2\nexit 1",
        );
        let err = GhForge::new(gh)
            .set_milestone(&repo(), ItemKind::Pr, 1, Some("v2.1"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
    }
}
