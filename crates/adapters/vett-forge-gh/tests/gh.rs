use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use vett_core::error::PortErrorKind;
use vett_core::forge::{ItemState, ListQuery, PrReviewState, PrReviews, StateFilter};
use vett_core::ports::Forge;
use vett_core::project::RepoSlug;
use vett_forge_gh::GhForge;
use vett_forge_gh::args::{issue_list_args, pr_list_args};
use vett_forge_gh::parse::{classify_failure, parse_issues, parse_prs};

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
            "number,title,author,state,isDraft,url,headRefName,isCrossRepository,baseRefName,milestone,labels,updatedAt,reviewRequests,reviews,mergeable,statusCheckRollup",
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
    assert_eq!(prs[0].reviews.requested, ["carol", "core"]);
    let states: Vec<_> = prs[0]
        .reviews
        .reviews
        .iter()
        .map(|r| (r.author.as_str(), r.state))
        .collect();
    assert_eq!(
        states,
        [
            ("dave", PrReviewState::Commented),
            ("erin", PrReviewState::ChangesRequested)
        ],
        "an unknown state is skipped"
    );
    assert_eq!(
        prs[1].reviews,
        PrReviews::default(),
        "absent fields are empty"
    );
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
    assert_eq!(issues[0].parent, Some(7));
    assert_eq!(
        issues[0].blocked_by,
        [9],
        "a closed blocker no longer blocks"
    );
    assert_eq!((issues[1].parent, issues[1].blocked_by.len()), (None, 0));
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
    let scope = classify_failure(
        "gh: Your token has not been granted the required scopes to execute this query. \
         The 'login' field requires one of the following scopes: ['read:project'] (INSUFFICIENT_SCOPES)",
    );
    assert_eq!(scope.kind, PortErrorKind::Auth);
    assert_eq!(
        scope.hint.as_deref(),
        Some("run `gh auth refresh -s project`")
    );
    assert_eq!(
        classify_failure("gh auth login").hint.as_deref(),
        Some("run `gh auth login`")
    );
}

/// Writes the script to a temp name, closes it, sets the mode, then renames it into
/// place. Executing it right away can still fail with ETXTBSY on Linux while another test
/// thread's fork holds the inherited write handle; `vett_proc` retries the spawn then.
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
    use vett_core::review::{PostComment, PostReview, Side, Verdict};
    use vett_forge_gh::args::{
        post_review_args, post_review_body, pr_head_args, pull_info_args, review_requests_args,
    };
    use vett_forge_gh::parse::{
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
                "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft,milestone,labels,reviewRequests,reviews,mergeable,statusCheckRollup",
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
                "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft,milestone,labels,reviewRequests,reviews,mergeable,statusCheckRollup",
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
        assert_eq!(first.reviews.requested, ["me"]);
        assert_eq!(first.reviews.reviews[0].state, PrReviewState::Approved);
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
        let err = vett_forge_gh::parse::classify_output_failure(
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
            vett_forge_gh::parse::classify_output_failure("gh: Validation Failed (HTTP 422)", "");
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
    use vett_core::forge::{ItemKind, LabelEdit, MilestoneState};
    use vett_forge_gh::args::{
        LINKED_PRS_QUERY, PROJECT_ITEMS_BATCH, edit_labels_args, issue_args, labels_args,
        milestone_items_args, milestone_linked_prs_args, milestones_args, project_items_args,
        project_items_query, set_milestone_args, set_pr_draft_args,
    };
    use vett_forge_gh::parse::{
        parse_issue, parse_labels, parse_linked_prs, parse_milestone_items,
        parse_milestone_pull_requests, parse_milestones, parse_project_items, parse_release,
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
    fn issue_graph_args_are_one_paginated_graphql_query() {
        use vett_forge_gh::args::{issue_graph_args, issue_graph_query};
        let args = issue_graph_args(&repo(), false);
        assert_eq!(
            args,
            [
                "api",
                "graphql",
                "--paginate",
                "--slurp",
                "-f",
                &format!("query={}", issue_graph_query(false)),
                "-f",
                "owner=acme",
                "-f",
                "name=widget",
            ]
        );
        assert!(issue_graph_query(false).contains("states: [OPEN])"));
        assert!(issue_graph_query(true).contains("states: [OPEN, CLOSED])"));
        for part in [
            "$endCursor: String",
            "pageInfo { hasNextPage endCursor }",
            "parent { number title state url repository { nameWithOwner } }",
            "blockedBy(first: 50)",
            "closedByPullRequestsReferences(first: 10, includeClosedPrs: true)",
        ] {
            assert!(issue_graph_query(false).contains(part), "{part}");
        }
    }

    #[test]
    fn comment_and_assignee_args() {
        use vett_forge_gh::args::{add_assignees_args, add_comment_args, comment_body};
        assert_eq!(
            add_comment_args(&repo(), 4),
            [
                "api",
                "repos/acme/widget/issues/4/comments",
                "--method",
                "POST",
                "--input",
                "-",
                "--jq",
                ".html_url"
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&comment_body("a \"b\"\n")).unwrap();
        assert_eq!(body["body"], "a \"b\"\n");
        assert_eq!(
            add_assignees_args(&repo(), 4, &["al".into(), "bo".into()]),
            [
                "issue",
                "edit",
                "4",
                "--repo",
                "acme/widget",
                "--add-assignee",
                "al,bo"
            ]
        );
    }

    #[test]
    fn parses_the_issue_graph_with_stubs_for_links() {
        use vett_core::issue_graph::IssueKey;
        use vett_forge_gh::parse::parse_issue_graph;
        let issues = parse_issue_graph(&repo(), &read("issue_graph.json")).unwrap();
        let full: Vec<u64> = issues
            .iter()
            .filter(|i| !i.stub)
            .map(|i| i.key.number)
            .collect();
        assert_eq!(full, [1, 2, 3]);
        let parser = issues
            .iter()
            .find(|i| i.key.number == 2 && !i.stub)
            .unwrap();
        assert_eq!(parser.author, "ghost");
        assert_eq!(parser.assignees, ["bob"]);
        assert_eq!(parser.size(), 3);
        assert_eq!(parser.parent, Some(IssueKey::new(repo(), 1)));
        let lib: RepoSlug = "acme/lib".parse().unwrap();
        assert_eq!(
            parser.blocked_by,
            [IssueKey::new(repo(), 9), IssueKey::new(lib.clone(), 4)]
        );
        assert_eq!(parser.closing_prs[0].number, 7);
        assert!(parser.in_progress());
        let stubs: Vec<(String, ItemState)> = issues
            .iter()
            .filter(|i| i.stub)
            .map(|i| (i.key.to_string(), i.state))
            .collect();
        assert_eq!(
            stubs,
            [
                ("acme/widget#1".to_string(), ItemState::Open),
                ("acme/widget#9".to_string(), ItemState::Closed),
                ("acme/lib#4".to_string(), ItemState::Open),
            ]
        );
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
    fn pr_ready_and_back_to_draft() {
        assert_eq!(
            set_pr_draft_args(&repo(), 7, false),
            ["pr", "ready", "7", "--repo", "acme/widget"]
        );
        assert_eq!(
            set_pr_draft_args(&repo(), 7, true),
            ["pr", "ready", "7", "--repo", "acme/widget", "--undo"]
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
    fn parses_issue_comments_across_pages() {
        let json = r#"[[{"user": {"login": "maria"}, "body": "Also on iOS."}],
                       [{"user": null, "body": null}]]"#;
        let comments = vett_forge_gh::parse::parse_issue_comments(json).unwrap();
        assert_eq!(
            comments,
            [
                vett_core::forge::IssueComment {
                    author: "maria".into(),
                    body: "Also on iOS.".into(),
                },
                vett_core::forge::IssueComment {
                    author: "ghost".into(),
                    body: String::new(),
                },
            ]
        );
        assert_eq!(
            vett_forge_gh::args::issue_comments_args(&repo(), 40),
            [
                "api",
                "repos/acme/widget/issues/40/comments?per_page=100",
                "--paginate",
                "--slurp"
            ]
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
    fn parses_the_milestone_pull_requests_merged_or_not() {
        let prs = parse_milestone_pull_requests(&repo(), &read("milestone_items.json")).unwrap();
        let got: Vec<(u64, ItemKind, ItemState)> =
            prs.iter().map(|p| (p.number, p.kind, p.state)).collect();
        assert_eq!(
            got,
            [
                (41, ItemKind::Pr, ItemState::Merged),
                (42, ItemKind::Pr, ItemState::Closed)
            ]
        );
    }

    #[test]
    fn draft_releases_post_a_draft() {
        assert_eq!(
            vett_forge_gh::args::release_create_args(&repo()),
            [
                "api",
                "repos/acme/widget/releases",
                "--method",
                "POST",
                "--input",
                "-"
            ]
        );
        let body: serde_json::Value = serde_json::from_str(&vett_forge_gh::args::new_release_body(
            &vett_core::forge::NewRelease {
                tag: "v1.0.0".into(),
                name: "Widget 1.0".into(),
                body: "notes".into(),
            },
        ))
        .unwrap();
        assert_eq!(
            body,
            serde_json::json!({"tag_name": "v1.0.0", "name": "Widget 1.0", "body": "notes", "draft": true})
        );
        let r = parse_release(
            r#"{"tag_name":"v1.0.0","html_url":"https://github.com/acme/widget/releases/tag/untagged-1","draft":true}"#,
        )
        .unwrap();
        assert_eq!(r.tag, "v1.0.0");
        assert!(r.draft);
        assert!(r.url.ends_with("untagged-1"));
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
    }

    #[tokio::test]
    async fn edit_labels_edits_then_reads_the_items_labels() {
        let dir = tempfile::tempdir().unwrap();
        let calls = dir.path().join("calls");
        let script = format!(
            "printf '%s ' \"$@\" >> '{calls}'\necho >> '{calls}'\ncase \"$2\" in\n  view) echo '{{\"labels\":[{{\"id\":\"L1\",\"name\":\"cli\"}},{{\"id\":\"L2\",\"name\":\"bug\"}}]}}' ;;\n  *) : ;;\nesac",
            calls = calls.display(),
        );
        let forge = GhForge::new(fake_gh(dir.path(), &script));
        let edit = LabelEdit {
            add: vec!["bug".into()],
            remove: vec![],
        };
        let labels = forge
            .edit_labels(&repo(), ItemKind::Pr, 6, &edit)
            .await
            .unwrap();
        assert_eq!(labels, ["cli", "bug"]);
        assert_eq!(
            std::fs::read_to_string(&calls).unwrap(),
            "pr edit 6 --repo acme/widget --add-label bug \n\
             pr view 6 --repo acme/widget --json labels \n"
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
    fn issue_relations_ask_for_each_issue_by_alias() {
        let query = vett_forge_gh::args::issue_relations_query(&[4, 12]);
        for part in [
            "i4: issue(number: 4) { ...L }",
            "i12: issue(number: 12) { ...L }",
            "fragment L on Issue",
            "blockedBy(first: 50)",
        ] {
            assert!(query.contains(part), "{part}: {query}");
        }
    }

    #[test]
    fn parses_issue_relations_of_the_same_repository_only() {
        let json = r#"{"data": {"repository": {
            "i4": {"parent": {"number": 1, "repository": {"nameWithOwner": "acme/widget"}},
                   "blockedBy": {"nodes": [
                     {"number": 8, "state": "OPEN", "repository": {"nameWithOwner": "acme/widget"}},
                     {"number": 9, "state": "CLOSED", "repository": {"nameWithOwner": "acme/widget"}}]}},
            "i5": {"parent": {"number": 2, "repository": {"nameWithOwner": "acme/other"}},
                   "blockedBy": {"nodes": []}},
            "i6": null
        }}}"#;
        let found = vett_forge_gh::parse::parse_issue_relations(&repo(), json).unwrap();
        assert_eq!(
            found.len(),
            1,
            "#5 links elsewhere, #6 is no issue: {found:?}"
        );
        assert_eq!(found[&4].parent, Some(1));
        assert_eq!(found[&4].blocked_by, [8]);
        let err = vett_forge_gh::parse::parse_issue_relations(
            &repo(),
            r#"{"data": {"repository": null}}"#,
        )
        .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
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

mod create {
    use vett_core::forge::{BoardRef, ItemKind, NewIssue, NewPr};
    use vett_forge_gh::args::{
        create_issue_args, create_pr_args, item_add_args, item_edit_args, pr_for_head_args,
    };
    use vett_forge_gh::parse::{
        already_exists_url, parse_board, parse_created, parse_item_add, parse_pr_for_head,
    };

    use super::*;

    fn new_pr(draft: bool) -> NewPr {
        NewPr {
            base: "main".into(),
            head: "vett/42-fix".into(),
            title: "-Fix login".into(),
            body: "Closes #42".into(),
            draft,
        }
    }

    fn new_issue() -> NewIssue {
        NewIssue {
            title: "Crash".into(),
            body: "b".into(),
            milestone: Some("v2.1".into()),
            labels: vec!["bug".into(), "p1".into()],
        }
    }

    #[test]
    fn pr_create_argv_joins_values_and_reads_the_body_from_stdin() {
        assert_eq!(
            create_pr_args(&repo(), &new_pr(true)),
            [
                "pr",
                "create",
                "--repo",
                "acme/widget",
                "--base=main",
                "--head=vett/42-fix",
                "--title=-Fix login",
                "--body-file",
                "-",
                "--draft",
            ]
        );
        assert!(!create_pr_args(&repo(), &new_pr(false)).contains(&"--draft".to_string()));
        assert_eq!(
            pr_for_head_args(&repo(), "vett/x"),
            [
                "pr",
                "list",
                "--repo",
                "acme/widget",
                "--head=vett/x",
                "--state",
                "open",
                "--json",
                "number,url,isCrossRepository",
                "--limit",
                "100",
            ]
        );
    }

    #[test]
    fn issue_create_and_board_argv() {
        assert_eq!(
            create_issue_args(&repo(), &new_issue()),
            [
                "issue",
                "create",
                "--repo",
                "acme/widget",
                "--title=Crash",
                "--body-file",
                "-",
                "--milestone=v2.1",
                "--label=bug",
                "--label=p1",
            ]
        );
        assert_eq!(
            item_add_args(3, "acme", "https://github.com/acme/widget/issues/5"),
            [
                "project",
                "item-add",
                "3",
                "--owner=acme",
                "--url=https://github.com/acme/widget/issues/5",
                "--format",
                "json",
            ]
        );
        assert_eq!(
            item_edit_args("I", "P", "F", "O"),
            [
                "project",
                "item-edit",
                "--id=I",
                "--project-id=P",
                "--field-id=F",
                "--single-select-option-id=O",
            ]
        );
    }

    #[test]
    fn parses_created_urls_and_the_already_exists_message() {
        let c = parse_created(
            "Creating pull request for vett/x into main in acme/widget\n\nhttps://github.com/acme/widget/pull/57\n",
            ItemKind::Pr,
        )
        .unwrap();
        assert_eq!(
            (c.number, c.url.as_str()),
            (57, "https://github.com/acme/widget/pull/57")
        );
        let c =
            parse_created("https://github.com/acme/widget/issues/9\n", ItemKind::Issue).unwrap();
        assert_eq!(c.number, 9);
        assert!(parse_created("nothing here", ItemKind::Issue).is_err());
        assert!(parse_created("https://github.com/acme/widget/pull/9", ItemKind::Issue).is_err());
        let stderr = "a pull request for branch \"vett/x\" into branch \"main\" already exists:\nhttps://github.com/acme/widget/pull/12\n";
        assert_eq!(
            already_exists_url(stderr).as_deref(),
            Some("https://github.com/acme/widget/pull/12")
        );
        assert_eq!(already_exists_url("HTTP 422: Validation Failed"), None);
        let open =
            parse_pr_for_head(&std::fs::read_to_string(fixture("pr_for_head.json")).unwrap())
                .unwrap()
                .unwrap();
        assert_eq!(open.number, 12);
        assert_eq!(parse_pr_for_head("[]").unwrap(), None);
        // `gh pr list --head` matches the branch name alone, so a fork's `main` is listed
        // too; it is not a pull request of this repository's branch.
        let fork = r#"{"number":99,"url":"https://github.com/acme/widget/pull/99","isCrossRepository":true}"#;
        let own = r#"{"number":12,"url":"https://github.com/acme/widget/pull/12","isCrossRepository":false}"#;
        assert_eq!(parse_pr_for_head(&format!("[{fork}]")).unwrap(), None);
        let found = parse_pr_for_head(&format!("[{fork},{own}]")).unwrap();
        assert_eq!(found.map(|p| p.number), Some(12));
        assert_eq!(
            parse_item_add(r#"{"id":"PVTI_1","title":"x"}"#).unwrap(),
            "PVTI_1"
        );
    }

    #[test]
    fn parses_boards_by_number_or_title() {
        let json = std::fs::read_to_string(fixture("boards.json")).unwrap();
        let b = parse_board(&json, &repo(), &BoardRef::Title("roadmap".into())).unwrap();
        assert_eq!(b.id, "PVT_repo");
        assert_eq!(b.info.number, 3);
        assert_eq!(b.info.statuses, ["Todo", "In Progress", "Done"]);
        let (field, options) = b.status_field.unwrap();
        assert_eq!(field, "PVTSSF_status");
        assert_eq!(options[1], ("o2".to_string(), "In Progress".to_string()));
        let t = parse_board(&json, &repo(), &BoardRef::Number(7)).unwrap();
        assert_eq!(t.info.title, "Triage");
        assert!(t.status_field.is_none() && t.info.statuses.is_empty());
        let e = parse_board(&json, &repo(), &BoardRef::Number(99)).unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound);
    }

    /// A fake gh that records each call's argv (one file per call) and stdin, and answers
    /// per subcommand.
    fn recording_gh(dir: &Path, answers: &str) -> PathBuf {
        fake_gh(
            dir,
            &format!(
                "n=$(ls '{d}' | grep -c '^call') ; printf '%s\\n' \"$@\" > '{d}/call'$n\n\
                 cat > '{d}/stdin'$n\n{answers}",
                d = dir.display()
            ),
        )
    }

    fn call(dir: &Path, n: usize) -> Vec<String> {
        std::fs::read_to_string(dir.join(format!("call{n}")))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[tokio::test]
    async fn create_pr_sends_the_body_on_stdin_and_reports_an_existing_pr() {
        let dir = tempfile::tempdir().unwrap();
        let gh = recording_gh(dir.path(), "echo 'https://github.com/acme/widget/pull/57'");
        let created = GhForge::new(gh)
            .create_pr(&repo(), &new_pr(false))
            .await
            .unwrap();
        assert_eq!(created.number, 57);
        assert_eq!(call(dir.path(), 0)[..2], ["pr", "create"]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("stdin0")).unwrap(),
            "Closes #42"
        );

        let dir = tempfile::tempdir().unwrap();
        let gh = recording_gh(
            dir.path(),
            "printf 'a pull request for branch \"vett/42-fix\" into branch \"main\" already exists:\\nhttps://github.com/acme/widget/pull/12\\n' >&2\nexit 1",
        );
        let e = GhForge::new(gh)
            .create_pr(&repo(), &new_pr(false))
            .await
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Conflict);
        assert_eq!(
            e.hint.as_deref(),
            Some("https://github.com/acme/widget/pull/12")
        );
    }

    #[tokio::test]
    async fn create_issue_returns_the_new_issue() {
        let dir = tempfile::tempdir().unwrap();
        let gh = recording_gh(
            dir.path(),
            "echo 'https://github.com/acme/widget/issues/88'",
        );
        let created = GhForge::new(gh)
            .create_issue(&repo(), &new_issue())
            .await
            .unwrap();
        assert_eq!(created.number, 88);
        assert!(call(dir.path(), 0).contains(&"--label=p1".to_string()));
        let mut bad = new_issue();
        bad.labels = vec!["a,b".into()];
        let e = GhForge::new("/nonexistent/gh")
            .create_issue(&repo(), &bad)
            .await
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid);
    }

    #[tokio::test]
    async fn add_to_board_adds_then_sets_the_status_by_ids() {
        let dir = tempfile::tempdir().unwrap();
        let gh = recording_gh(
            dir.path(),
            &format!(
                "case \"$1 $2\" in\n\
                   'api graphql') cat '{}' ;;\n\
                   'project item-add') echo '{{\"id\":\"PVTI_9\"}}' ;;\n\
                   'project item-edit') echo ok ;;\n\
                 esac",
                fixture("boards.json").display()
            ),
        );
        GhForge::new(gh)
            .add_to_board(
                &repo(),
                &BoardRef::Title("Roadmap".into()),
                "https://github.com/acme/widget/issues/5",
                Some("In Progress"),
            )
            .await
            .unwrap();
        assert_eq!(call(dir.path(), 1)[..3], ["project", "item-add", "3"]);
        assert_eq!(
            call(dir.path(), 2),
            [
                "project",
                "item-edit",
                "--id=PVTI_9",
                "--project-id=PVT_repo",
                "--field-id=PVTSSF_status",
                "--single-select-option-id=o2",
            ]
        );
        // An unknown status adds nothing.
        let dir2 = tempfile::tempdir().unwrap();
        let gh = recording_gh(
            dir2.path(),
            &format!("cat '{}'", fixture("boards.json").display()),
        );
        let e = GhForge::new(gh)
            .add_to_board(&repo(), &BoardRef::Number(3), "u", Some("Nope"))
            .await
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::Invalid);
        assert!(!dir2.path().join("call1").exists());
    }
}

mod project_views {
    use super::*;
    use vett_core::forge::BoardRef;
    use vett_core::project_view::*;
    use vett_forge_gh::parse::{parse_linked_boards, parse_project_snapshot, parse_project_views};

    const BOARDS_REPO: &str = "acme/widget";
    const BOARDS_NUMBER: u64 = 3;

    fn read(name: &str) -> String {
        std::fs::read_to_string(fixture(name)).unwrap()
    }

    fn slug(s: &str) -> RepoSlug {
        s.parse().unwrap()
    }

    #[test]
    fn views_of_the_board_by_title() {
        let views = parse_project_views(
            &read("project_views.json"),
            &slug("o/a"),
            &BoardRef::Title("roadmap".into()),
        )
        .unwrap();
        assert_eq!(views.len(), 2);
        assert_eq!(
            views[0],
            ProjectView {
                number: 1,
                name: "Bugs".into(),
                layout: ViewLayout::Table,
                filter: Some("label:bug -status:Done".into()),
                sort: vec![SortField {
                    field: "Priority".into(),
                    direction: SortDirection::Desc
                }]
            }
        );
        assert_eq!(views[1].layout, ViewLayout::Board);
        assert_eq!(views[1].filter, None);
    }

    #[test]
    fn unknown_board_is_not_found_with_hint() {
        let e = parse_project_views(
            &read("project_views.json"),
            &slug("o/a"),
            &BoardRef::Number(99),
        )
        .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound);
        assert!(format!("{e:?}").contains("read:project"));
    }

    #[test]
    fn linked_boards_are_the_repository_ones() {
        assert_eq!(
            parse_linked_boards(&read("boards.json")).unwrap(),
            vec![(3, "Roadmap".to_string())]
        );
    }

    #[test]
    fn snapshot_pages_fields_and_items() {
        let s = parse_project_snapshot(&read("project_snapshot.json")).unwrap();
        assert_eq!((s.number, s.title.as_str()), (7, "Roadmap"));
        assert_eq!(s.fields.len(), 5);
        assert!(
            matches!(s.fields.iter().find(|f| f.name == "Sprint").unwrap().kind, FieldKind::Iteration { ref iterations } if iterations.len() == 2)
        );
        assert_eq!(
            s.fields.iter().find(|f| f.name == "Title").unwrap().kind,
            FieldKind::Builtin
        );
        let nums: Vec<_> = s.entries.iter().map(|e| (e.kind, e.number)).collect();
        assert_eq!(
            nums,
            vec![
                (ContentKind::Issue, 12),
                (ContentKind::Pr, 30),
                (ContentKind::Draft, 0),
                (ContentKind::Issue, 13)
            ]
        );
        let e = &s.entries[0];
        assert_eq!(
            e.field("Priority"),
            Some(&FieldValue::SingleSelect {
                name: "P1".into(),
                color: "RED".into()
            })
        );
        assert_eq!(e.field("Estimate"), Some(&FieldValue::Number(3.0)));
        assert_eq!(e.assignees, vec!["ann".to_string()]);
        assert_eq!(e.linked_prs[0].number, 30);
        assert_eq!(e.parent.as_deref(), Some("acme/widget#5"));
        assert_eq!(e.blocked_by, [8], "open blockers of the same repository");
        assert_eq!(e.issue_type.as_deref(), Some("Bug"));
        assert_eq!(e.repo, Some(slug("acme/widget")));
        assert!(s.entries[1].is_draft_pr);
        assert_eq!(s.entries[2].author, "carol");
        assert!(s.entries[3].fields.is_empty());
    }

    #[test]
    fn snapshot_query_picks_owner_kind() {
        assert!(
            vett_forge_gh::args::project_snapshot_query(true)
                .contains("organization(login: $login)")
        );
        assert!(vett_forge_gh::args::project_snapshot_query(false).contains("user(login: $login)"));
    }

    #[test]
    fn snapshot_query_fetches_all_field_values() {
        let q = vett_forge_gh::args::project_snapshot_query(true);
        assert!(q.contains("fieldValues(first: 50)"));
        assert!(!q.contains("labels(first: 20)"));
    }

    #[test]
    fn missing_project_is_not_found_with_scope_hint() {
        let e = parse_project_snapshot(r#"[{"data":{"organization":{"projectV2":null}}}]"#)
            .unwrap_err();
        assert_eq!(e.kind, PortErrorKind::NotFound);
        assert!(format!("{e:?}").contains("read:project"));
    }

    #[tokio::test]
    async fn snapshot_resolves_board_then_pages() {
        let dir = tempfile::tempdir().unwrap();
        let gh = fake_gh(
            dir.path(),
            &format!(
                "echo \"$*\" >> {calls}\ncase \"$*\" in *--paginate*) cat {snap};; *) cat {boards};; esac",
                calls = dir.path().join("calls").display(),
                snap = fixture("project_snapshot.json").display(),
                boards = fixture("boards.json").display()
            ),
        );
        let forge = GhForge::new(gh);
        let s = forge
            .project_snapshot(
                &slug(BOARDS_REPO),
                &BoardRef::Number(BOARDS_NUMBER),
                Some("label:bug"),
            )
            .await
            .unwrap();
        assert_eq!(s.entries.len(), 4);
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert_eq!(calls.lines().count(), 2);
        let last = calls.lines().nth(1).unwrap();
        assert!(
            last.contains("organization(login: $login)")
                && last.contains("login=acme")
                && last.contains("number=3")
                && last.contains("q=label:bug")
        );
    }

    #[test]
    fn snapshot_query_takes_view_filter() {
        let q = vett_forge_gh::args::project_snapshot_query(true);
        assert!(q.contains("$q: String"));
        assert!(q.contains("items(first: 100, after: $endCursor, query: $q)"));
    }

    #[test]
    fn snapshot_args_pass_filter_only_when_given() {
        use vett_forge_gh::args::project_snapshot_args;
        let with = project_snapshot_args("acme", true, 3, Some("assignee:@me -status:Done"));
        let i = with.iter().position(|a| a == "q=assignee:@me -status:Done");
        assert_eq!(with[i.unwrap() - 1], "-f");
        for none in [None, Some(""), Some("  ")] {
            let args = project_snapshot_args("acme", true, 3, none);
            assert!(!args.iter().any(|a| a.starts_with("q=")), "{args:?}");
        }
    }

    #[test]
    fn parses_mergeable_and_status_check_rollup() {
        let json = r#"[
            {
                "number": 99,
                "title": "Rebase needed",
                "state": "OPEN",
                "author": {"login": "alice"},
                "url": "https://github.com/acme/widget/pull/99",
                "baseRefName": "main",
                "headRefName": "feat",
                "isDraft": false,
                "updatedAt": "2026-04-01T10:00:00Z",
                "mergeable": "CONFLICTING",
                "statusCheckRollup": [
                    {"__typename": "CheckRun", "name": "clippy", "status": "COMPLETED", "conclusion": "FAILURE", "detailsUrl": "https://ci/1"},
                    {"__typename": "CheckRun", "name": "fmt", "status": "COMPLETED", "conclusion": "SUCCESS"},
                    {"__typename": "StatusContext", "context": "build/deploy", "state": "PENDING", "targetUrl": "https://ci/2"}
                ]
            }
        ]"#;
        let prs = vett_forge_gh::parse::parse_prs(&slug("acme/widget"), json).unwrap();
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[0].mergeable, vett_core::forge::MergeState::Conflicting);
        let ci = prs[0].ci_status.as_ref().expect("ci status parsed");
        assert_eq!(ci.state, Some(vett_core::forge::CiConclusion::Failure));
        assert_eq!(ci.failed.len(), 1);
        assert_eq!(ci.failed[0].name, "clippy");
        assert_eq!(ci.pending, 1);
        assert_eq!(ci.total, 3);
    }

    #[test]
    fn review_requests_args_respects_custom_limit() {
        let args = vett_forge_gh::args::review_requests_args_with_limit(&repo(), 25);
        let i = args.iter().position(|a| a == "--limit").unwrap();
        assert_eq!(args[i + 1], "25");
        // Not capped: the stream asks for one more than it keeps to see a repo was cut off.
        let args = vett_forge_gh::args::review_requests_args_with_limit(&repo(), 201);
        assert_eq!(args[i + 1], "201");
    }

    #[tokio::test]
    async fn retries_transient_502_on_project_items() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("retried");
        let gh = fake_gh(
            dir.path(),
            &format!(
                "if [ ! -f '{m}' ]; then touch '{m}'; echo 'gh: Bad Gateway (HTTP 502)' >&2; exit 1; fi\ncat '{items}'",
                m = marker.display(),
                items = fixture("project_items.json").display(),
            ),
        );
        let found = GhForge::new(gh)
            .project_items(&repo(), &[41])
            .await
            .unwrap();
        assert_eq!(found[&41].len(), 3);
    }
}

mod review_threads {
    use vett_forge_gh::args::{review_threads_args, review_threads_query};
    use vett_forge_gh::parse::parse_unresolved_threads;

    use super::*;

    #[test]
    fn review_threads_args_are_one_aliased_graphql_query() {
        let args = review_threads_args(&repo(), &[5, 6]);
        assert_eq!(
            args,
            [
                "api",
                "graphql",
                "-f",
                &format!("query={}", review_threads_query(&[5, 6])),
                "-f",
                "owner=acme",
                "-f",
                "name=widget",
            ]
        );
        let query = review_threads_query(&[5, 6]);
        for part in [
            "repository(owner: $owner, name: $name)",
            "p5: pullRequest(number: 5) { ...T }",
            "p6: pullRequest(number: 6) { ...T }",
            "reviewThreads(first: 100) { nodes { isResolved isOutdated } }",
        ] {
            assert!(query.contains(part), "{part}: {query}");
        }
    }

    #[test]
    fn counts_unresolved_threads_that_are_not_outdated() {
        let json = r#"{"data": {"repository": {
            "p5": {"reviewThreads": {"nodes": [
                {"isResolved": true, "isOutdated": false},
                {"isResolved": false, "isOutdated": false},
                {"isResolved": false, "isOutdated": false},
                {"isResolved": false, "isOutdated": true}
            ]}},
            "p6": {"reviewThreads": {"nodes": []}},
            "p7": null
        }}}"#;
        let found = parse_unresolved_threads(json).unwrap();
        assert_eq!(found.get(&5), Some(&2));
        assert_eq!(found.get(&6), Some(&0));
        assert_eq!(found.get(&7), None, "a missing PR is left out");
    }

    #[test]
    fn what_reviewers_wrote_and_nobody_resolved() {
        use vett_forge_gh::args::pr_feedback_args;
        use vett_forge_gh::parse::parse_pr_feedback;
        let args = pr_feedback_args(&repo(), 5);
        assert_eq!(args[args.len() - 1], "number=5");
        let json = r#"{"data": {"repository": {"pullRequest": {
            "reviews": {"pageInfo": {"hasPreviousPage": false}, "nodes": [
                {"author": {"login": "ana"}, "state": "CHANGES_REQUESTED", "body": "Add a test"},
                {"author": null, "state": "COMMENTED", "body": ""}]},
            "reviewThreads": {"pageInfo": {"hasPreviousPage": true}, "nodes": [
                {"isResolved": true, "path": "a.rs", "line": 1, "comments": {"nodes": []}},
                {"isResolved": false, "path": "b.rs", "line": null, "comments": {"nodes": [
                    {"author": null, "body": "Why?"}]}}]}
        }}}}"#;
        let found = parse_pr_feedback(json).unwrap();
        assert_eq!(found.reviews.len(), 1);
        assert_eq!(found.reviews[0].body, "Add a test");
        assert_eq!(found.unresolved.len(), 1);
        assert_eq!(found.unresolved[0].path, "b.rs");
        assert_eq!(found.unresolved[0].comments[0].author, "ghost");
        assert!(found.more);
        let none = r#"{"data": {"repository": {"pullRequest": null}}}"#;
        let err = parse_pr_feedback(none).unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
    }

    #[test]
    fn review_threads_of_a_missing_repository_are_not_found() {
        let err = parse_unresolved_threads(r#"{"data": {"repository": null}}"#).unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
    }
}

mod milestone_writes {
    use vett_core::Timestamp;
    use vett_core::forge::{MilestoneEdit, MilestoneState, NewMilestone};

    use super::*;

    const MILESTONE: &str = r#"{"url": "https://api.github.com/repos/acme/widget/milestones/4",
        "html_url": "https://github.com/acme/widget/milestone/4", "number": 4, "title": "v0.5.0",
        "description": "Next", "state": "open", "open_issues": 0, "closed_issues": 0,
        "due_on": "2027-01-31T08:00:00Z"}"#;

    /// A fake gh that records its argv and stdin, then prints `MILESTONE`.
    fn gh(dir: &Path) -> PathBuf {
        let response = dir.join("response.json");
        std::fs::write(&response, MILESTONE).unwrap();
        fake_gh(
            dir,
            &format!(
                "printf '%s\\n' \"$@\" > '{d}/argv'\ncat > '{d}/stdin'\ncat '{r}'",
                d = dir.display(),
                r = response.display()
            ),
        )
    }

    fn argv(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("argv"))
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn stdin(dir: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(dir.join("stdin")).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn create_milestone_posts_the_fields_and_reads_the_new_milestone() {
        let dir = tempfile::tempdir().unwrap();
        let made = GhForge::new(gh(dir.path()))
            .create_milestone(
                &repo(),
                &NewMilestone {
                    title: "v0.5.0".into(),
                    description: "Next".into(),
                    due_on: Some("2027-01-31T12:00:00Z".parse::<Timestamp>().unwrap()),
                },
            )
            .await
            .unwrap();
        assert_eq!(made.number, 4);
        assert_eq!(made.repo, repo());
        assert_eq!(made.state, MilestoneState::Open);
        assert_eq!(
            argv(dir.path()),
            [
                "api",
                "repos/acme/widget/milestones",
                "--method",
                "POST",
                "--input",
                "-"
            ]
        );
        assert_eq!(
            stdin(dir.path()),
            serde_json::json!({
                "title": "v0.5.0",
                "description": "Next",
                "due_on": "2027-01-31T12:00:00Z",
            })
        );
    }

    #[tokio::test]
    async fn update_milestone_patches_only_the_given_fields() {
        let dir = tempfile::tempdir().unwrap();
        GhForge::new(gh(dir.path()))
            .update_milestone(
                &repo(),
                4,
                &MilestoneEdit {
                    due_on: Some(None),
                    state: Some(MilestoneState::Closed),
                    ..MilestoneEdit::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            argv(dir.path())[..4],
            ["api", "repos/acme/widget/milestones/4", "--method", "PATCH"]
        );
        assert_eq!(
            stdin(dir.path()),
            serde_json::json!({ "due_on": null, "state": "closed" })
        );
    }

    #[tokio::test]
    async fn delete_milestone_sends_a_delete() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "printf '%s\\n' \"$@\" > '{d}/argv'",
            d = dir.path().display()
        );
        GhForge::new(fake_gh(dir.path(), &script))
            .delete_milestone(&repo(), 4)
            .await
            .unwrap();
        assert_eq!(
            argv(dir.path()),
            [
                "api",
                "repos/acme/widget/milestones/4",
                "--method",
                "DELETE"
            ]
        );
    }
}

/// `gh api rate_limit` output with `graphql` GraphQL points left (of 5000).
fn rate_limit_json(rest: u64, graphql: u64) -> String {
    format!(
        r#"{{"resources":{{"core":{{"limit":5000,"remaining":{rest},"used":{},"reset":4102444800}},"graphql":{{"limit":5000,"remaining":{graphql},"used":{},"reset":4102444800}}}}}}"#,
        5000 - rest,
        5000 - graphql
    )
}

const REST_PULLS: &str = r#"[
  {"number":7,"title":"Fix it","user":{"login":"ana"},"state":"open","merged_at":null,"draft":true,
   "html_url":"https://github.com/acme/widget/pull/7","head":{"ref":"fix"},"base":{"ref":"main"},
   "milestone":{"title":"v1"},"labels":[{"name":"bug"}],"updated_at":"2026-12-01T10:00:00Z",
   "requested_reviewers":[{"login":"bo"}],"requested_teams":[{"slug":"core","name":"Core"}]},
  {"number":6,"title":"Old","user":null,"state":"closed","merged_at":"2026-11-01T10:00:00Z","draft":false,
   "html_url":"https://github.com/acme/widget/pull/6","head":{"ref":"old"},"base":{"ref":"main"},
   "milestone":null,"labels":[],"updated_at":"2026-11-01T10:00:00Z"}
]"#;

/// A fake `gh` that answers `api rate_limit` with `limits`, `api repos/...` with `rest`
/// (recording the path), and fails every other (GraphQL) command with `graphql_err`.
fn budget_gh(dir: &Path, limits: &str, rest: &str, graphql_err: &str) -> PathBuf {
    let limits_file = dir.join("limits.json");
    let rest_file = dir.join("rest.json");
    std::fs::write(&limits_file, limits).unwrap();
    std::fs::write(&rest_file, rest).unwrap();
    let calls = dir.join("calls");
    fake_gh(
        dir,
        &format!(
            "echo \"$*\" >> '{calls}'\n\
             if [ \"$1 $2\" = 'api rate_limit' ]; then cat '{limits}'; exit 0; fi\n\
             if [ \"$1\" = api ]; then cat '{rest}'; exit 0; fi\n\
             echo '{graphql_err}' >&2; exit 1",
            calls = calls.display(),
            limits = limits_file.display(),
            rest = rest_file.display(),
        ),
    )
}

#[tokio::test]
async fn low_graphql_budget_lists_prs_over_rest() {
    let dir = tempfile::tempdir().unwrap();
    let gh = budget_gh(
        dir.path(),
        &rate_limit_json(4000, 10),
        REST_PULLS,
        "should not be called",
    );
    let prs = GhForge::new(gh)
        .list_prs(&repo(), &q(StateFilter::Open, false))
        .await
        .unwrap();
    assert_eq!(prs.len(), 2);
    assert_eq!(prs[0].number, 7);
    assert!(prs[0].is_draft);
    assert_eq!(prs[0].head_ref, "fix");
    assert_eq!(prs[0].reviews.requested, ["bo", "core"]);
    assert_eq!(prs[1].state, ItemState::Merged);
    assert_eq!(prs[1].author, "ghost");
    let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
    assert!(!calls.contains("pr list"), "{calls}");
    assert!(
        calls.contains("api repos/acme/widget/pulls?state=open&sort=updated"),
        "{calls}"
    );
}

#[tokio::test]
async fn graphql_rate_limit_error_falls_back_to_rest() {
    let dir = tempfile::tempdir().unwrap();
    // The reading still shows budget left (stale), but GraphQL answers rate limited.
    let gh = budget_gh(
        dir.path(),
        &rate_limit_json(4000, 4000),
        r#"[{"number":3,"title":"Bug","user":{"login":"ana"},"assignees":[],"state":"open",
            "labels":[],"milestone":null,"html_url":"https://github.com/acme/widget/issues/3",
            "updated_at":"2026-12-01T10:00:00Z"},
           {"number":4,"title":"A PR","user":{"login":"ana"},"assignees":[],"state":"open",
            "labels":[],"milestone":null,"html_url":"https://github.com/acme/widget/pull/4",
            "updated_at":"2026-12-01T10:00:00Z","pull_request":{}}]"#,
        "GraphQL: API rate limit exceeded for user ID 1.",
    );
    let issues = GhForge::new(gh)
        .list_issues(&repo(), &q(StateFilter::Open, false))
        .await
        .unwrap();
    assert_eq!(issues.len(), 1, "pull requests are dropped");
    assert_eq!(issues[0].number, 3);
}

#[tokio::test]
async fn both_budgets_out_is_a_rate_limit_error_never_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let gh = fake_gh(
        dir.path(),
        &format!(
            "if [ \"$1 $2\" = 'api rate_limit' ]; then echo '{}'; exit 0; fi\n\
             if [ \"$1\" = api ]; then echo 'gh: API rate limit exceeded for user ID 1. (HTTP 403)' >&2; exit 1; fi\n\
             echo 'GraphQL: API rate limit exceeded for user ID 1.' >&2; exit 1",
            rate_limit_json(0, 0)
        ),
    );
    let forge = GhForge::new(gh);
    let err = forge
        .list_prs(&repo(), &q(StateFilter::Open, false))
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::RateLimited);
    let hint = err.hint.unwrap();
    assert!(hint.contains("resets at 2100-01-01T00:00:00Z"), "{hint}");
    let limits = forge.rate_limits(false).await.unwrap();
    assert_eq!(limits.graphql.remaining, 0);
    assert_eq!(limits.rest.limit, 5000);
}

#[test]
fn classifies_rate_limits_by_api() {
    let graphql = classify_failure("GraphQL: API rate limit exceeded for user ID 1.");
    assert_eq!(graphql.kind, PortErrorKind::RateLimited);
    assert!(graphql.message.contains("GraphQL"));
    // What `gh api graphql` prints: without the name of the API.
    let bare = classify_failure("gh: API rate limit already exceeded for user ID 1.");
    assert_eq!(bare.message, graphql.message);
    let rest = classify_failure("gh: API rate limit exceeded for user ID 1. (HTTP 403)");
    assert!(rest.message.contains("REST"));
    let secondary = classify_failure("You have exceeded a secondary rate limit.");
    assert_eq!(secondary.kind, PortErrorKind::RateLimited);
    assert!(secondary.message.contains("secondary"));
}

mod merging {
    use vett_core::forge::{CiConclusion, ItemState, MergeMethod, MergeState};
    use vett_forge_gh::args::{merge_pr_args, pr_merge_info_args, repo_merge_methods_args};
    use vett_forge_gh::parse::parse_pr_merge_info;

    use super::*;

    #[test]
    fn merge_args_pin_the_head_and_keep_the_branch() {
        assert_eq!(
            merge_pr_args(&repo(), 7, MergeMethod::Squash, "abc123"),
            [
                "pr",
                "merge",
                "7",
                "--repo",
                "acme/widget",
                "--squash",
                "--match-head-commit",
                "abc123"
            ]
        );
        assert_eq!(
            pr_merge_info_args(&repo(), 7),
            [
                "pr",
                "view",
                "7",
                "--repo",
                "acme/widget",
                "--json",
                "number,state,isDraft,headRefName,headRefOid,mergeable,statusCheckRollup"
            ]
        );
        assert_eq!(
            repo_merge_methods_args(&repo()),
            [
                "repo",
                "view",
                "acme/widget",
                "--json",
                "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed"
            ]
        );
    }

    #[test]
    fn parses_merge_info_with_checks_and_allowed_methods() {
        let pr = r#"{
            "number": 7, "state": "OPEN", "isDraft": false,
            "headRefName": "vett/fix", "headRefOid": "abc123", "mergeable": "MERGEABLE",
            "statusCheckRollup": [
                {"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"},
                {"__typename": "CheckRun", "name": "lint", "status": "IN_PROGRESS", "conclusion": ""},
                {"__typename": "StatusContext", "context": "ci/legacy", "state": "FAILURE"}
            ]
        }"#;
        let methods = r#"{"mergeCommitAllowed": false, "squashMergeAllowed": true, "rebaseMergeAllowed": true}"#;
        let graph = r#"{"data": {"repository": {"pullRequest": {
            "baseRefName": "vett/base", "reviewDecision": "CHANGES_REQUESTED",
            "reviewThreads": {"nodes": [{"isResolved": true}, {"isResolved": false}]},
            "closingIssuesReferences": {"nodes": [
                {"number": 3, "repository": {"nameWithOwner": "acme/widget"}},
                {"number": 4, "repository": {"nameWithOwner": "other/repo"}}
            ]}
        }}}}"#;
        let info = parse_pr_merge_info(pr, methods, graph, &repo()).unwrap();
        assert_eq!(info.base_ref, "vett/base");
        assert_eq!(
            info.review_decision,
            Some(vett_core::forge::ReviewDecision::ChangesRequested)
        );
        assert_eq!(info.unresolved_threads, 1);
        assert_eq!(info.closing_issues, [3]);
        assert_eq!(info.number, 7);
        assert_eq!(info.state, ItemState::Open);
        assert_eq!(info.head_ref, "vett/fix");
        assert_eq!(info.head_sha, "abc123");
        assert_eq!(info.mergeable, MergeState::Mergeable);
        assert_eq!(info.methods, [MergeMethod::Squash, MergeMethod::Rebase]);
        let states: Vec<(&str, CiConclusion)> = info
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.state))
            .collect();
        assert_eq!(
            states,
            [
                ("test", CiConclusion::Success),
                ("lint", CiConclusion::Pending),
                ("ci/legacy", CiConclusion::Failure)
            ]
        );
    }

    #[test]
    fn parses_a_merged_pull_request_without_checks() {
        let pr = r#"{"number": 9, "state": "MERGED", "headRefName": "x", "headRefOid": "d", "mergeable": "UNKNOWN", "statusCheckRollup": null}"#;
        let graph = r#"{"data": {"repository": {"pullRequest": {"baseRefName": "main", "reviewDecision": null}}}}"#;
        let info =
            parse_pr_merge_info(pr, r#"{"mergeCommitAllowed": true}"#, graph, &repo()).unwrap();
        assert_eq!(info.review_decision, None);
        assert_eq!(info.closing_issues, Vec::<u64>::new());
        assert_eq!(info.state, ItemState::Merged);
        assert_eq!(info.checks, Vec::new());
        assert_eq!(info.mergeable, MergeState::Unknown);
        assert_eq!(info.methods, [MergeMethod::Merge]);
    }

    #[test]
    fn set_base_and_graph_queries_name_the_pull_request() {
        use vett_forge_gh::args::{issue_links_args, pr_graph_args, set_pr_base_args};
        assert_eq!(
            set_pr_base_args(&repo(), 7, "main"),
            ["pr", "edit", "7", "--repo", "acme/widget", "--base=main"]
        );
        for args in [pr_graph_args(&repo(), 7), issue_links_args(&repo(), 7)] {
            assert_eq!(args[..2], ["api", "graphql"]);
            assert!(args.contains(&"owner=acme".to_string()), "{args:?}");
            assert!(args.contains(&"name=widget".to_string()), "{args:?}");
            assert!(args.contains(&"n=7".to_string()), "{args:?}");
        }
    }

    #[test]
    fn parses_issue_links() {
        use vett_forge_gh::parse::parse_issue_links;
        let json = r#"{"data": {"repository": {"issue": {
            "number": 5, "title": "Login", "state": "OPEN", "url": "u5",
            "repository": {"nameWithOwner": "acme/widget"},
            "blockedBy": {"nodes": [
                {"number": 2, "title": "Auth", "state": "OPEN", "url": "u2",
                 "repository": {"nameWithOwner": "acme/widget"},
                 "closedByPullRequestsReferences": {"nodes": [{"number": 11, "state": "MERGED"}]}}
            ]},
            "subIssues": {"nodes": [
                {"number": 6, "title": "Sub", "state": "CLOSED", "url": "u6", "repository": {"nameWithOwner": "acme/widget"}}
            ]},
            "blocking": {"nodes": [
                {"number": 9, "title": "Next", "state": "OPEN", "url": "u9",
                 "repository": {"nameWithOwner": "acme/widget"},
                 "blockedBy": {"nodes": [{"number": 5, "title": "Login", "state": "OPEN", "url": "u5", "repository": {"nameWithOwner": "acme/widget"}}]}}
            ]}
        }}}}"#;
        let links = parse_issue_links(json, &repo(), 5).unwrap();
        assert_eq!(links.issue.number, 5);
        assert_eq!(links.blocked_by[0].issue.number, 2);
        assert_eq!(links.blocked_by[0].prs, [(11, ItemState::Merged)]);
        assert_eq!(links.sub_issues[0].state, ItemState::Closed);
        assert_eq!(links.blocking[0].issue.number, 9);
        assert_eq!(links.blocking[0].blocked_by[0].number, 5);

        let missing = r#"{"data": {"repository": {"issue": null}}}"#;
        let err = parse_issue_links(missing, &repo(), 5).unwrap_err();
        assert_eq!(err.kind, vett_core::error::PortErrorKind::NotFound);
    }
}

mod workflow_runs {
    use vett_core::ci::is_failure;
    use vett_forge_gh::args::{rerun_failed_jobs_args, run_jobs_args, workflow_runs_args};
    use vett_forge_gh::parse::{parse_run_jobs, parse_workflow_runs};

    use super::*;

    fn read(name: &str) -> String {
        std::fs::read_to_string(fixture(name)).unwrap()
    }

    /// A `gh` that writes each call's arguments to a file, one call a line, and runs `body`.
    fn recording(dir: &Path, body: &str) -> (GhForge, PathBuf) {
        let calls = dir.join("calls");
        let script = format!("echo \"$*\" >> '{}'\n{body}", calls.display());
        (GhForge::new(fake_gh(dir, &script)), calls)
    }

    #[test]
    fn args() {
        assert_eq!(
            workflow_runs_args(&repo(), 500),
            ["api", "repos/acme/widget/actions/runs?per_page=100"]
        );
        assert_eq!(
            run_jobs_args(&repo(), 7, 2),
            [
                "api",
                "repos/acme/widget/actions/runs/7/jobs?per_page=100&page=2"
            ]
        );
        assert_eq!(
            rerun_failed_jobs_args(&repo(), 7),
            [
                "api",
                "repos/acme/widget/actions/runs/7/rerun-failed-jobs",
                "--method",
                "POST"
            ]
        );
    }

    #[test]
    fn parses_runs() {
        let runs = parse_workflow_runs(&repo(), &read("workflow_runs.json")).unwrap();
        let r = &runs[0];
        assert_eq!((r.id, r.workflow.as_str()), (50_298_346_094, "CI"));
        assert_eq!(r.title, "Fix login", "escape sequences are dropped");
        assert_eq!(r.branch.as_deref(), Some("fix/login"));
        assert_eq!(r.pr, Some(12), "not another repository's pull request");
        assert_eq!(r.attempt, 2);
        assert!(r.failed());
        assert_eq!(r.duration_ms(), Some(245_000), "of the latest attempt");
        let r = &runs[1];
        assert_eq!(r.workflow, "nightly.yml", "a workflow without a name");
        assert_eq!((&r.branch, r.pr, r.attempt), (&None, None, 1));
        assert!(!r.failed());
        assert_eq!(r.duration_ms(), None, "it still runs");
        assert_eq!(r.started_at, r.created_at);
    }

    #[test]
    fn parses_jobs() {
        let jobs = parse_run_jobs(&read("run_jobs.json")).unwrap();
        assert!(jobs[0].failed());
        assert_eq!(jobs[0].duration_ms(), Some(200_000));
        let failing: Vec<&str> = jobs[0]
            .steps
            .iter()
            .filter(|s| is_failure(s.conclusion.as_deref()))
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(failing, ["Run tests"]);
        assert!(!jobs[1].failed());
        assert_eq!((jobs[1].duration_ms(), jobs[1].url.as_str()), (None, ""));
    }

    #[tokio::test]
    async fn a_short_page_of_jobs_is_the_last() {
        let dir = tempfile::tempdir().unwrap();
        let body = format!("cat '{}'", fixture("run_jobs.json").display());
        let (forge, calls) = recording(dir.path(), &body);
        assert_eq!(forge.run_jobs(&repo(), 7).await.unwrap().len(), 2);
        assert_eq!(std::fs::read_to_string(calls).unwrap().lines().count(), 1);
    }

    #[tokio::test]
    async fn logs_are_read_with_older_gh_too() {
        let dir = tempfile::tempdir().unwrap();
        let (forge, calls) = recording(
            dir.path(),
            "case \"$*\" in *--allow*) echo 'unknown flag: --allow-escape-sequences' >&2; exit 1;; esac\nprintf 'a\\033[31mb\\n'",
        );
        let log = forge.job_log(&repo(), 9).await.unwrap();
        assert_eq!((log.text.as_str(), log.cut), ("a\u{1b}[31mb\n", false));
        assert_eq!(
            std::fs::read_to_string(calls).unwrap(),
            "api repos/acme/widget/actions/jobs/9/logs --allow-escape-sequences\n\
             api repos/acme/widget/actions/jobs/9/logs\n"
        );
    }

    #[tokio::test]
    async fn only_the_end_of_a_huge_log_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let (forge, _) = recording(
            dir.path(),
            "dd if=/dev/zero bs=1024 count=3000 2>/dev/null | tr '\\0' 'x'; echo end",
        );
        let log = forge.job_log(&repo(), 9).await.unwrap();
        assert!(log.cut && log.text.ends_with("xend\n"));
        assert_eq!(log.text.len(), 1024 * 1024);
    }

    #[tokio::test]
    async fn missing_logs_and_refused_reruns_say_why() {
        let dir = tempfile::tempdir().unwrap();
        let (forge, _) = recording(dir.path(), "echo 'gh: Gone (HTTP 410)' >&2; exit 1");
        let err = forge.job_log(&repo(), 9).await.unwrap_err();
        assert_eq!(err.kind, PortErrorKind::NotFound);
        assert!(err.message.contains("expired"), "{}", err.message);

        let dir = tempfile::tempdir().unwrap();
        let (forge, _) = recording(
            dir.path(),
            "echo '{\"message\":\"This workflow run cannot be retried\"}'; echo 'gh: This workflow run cannot be retried (HTTP 403)' >&2; exit 1",
        );
        let err = forge.rerun_failed_jobs(&repo(), 7).await.unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid);
        assert!(err.message.contains("cannot be retried"), "{}", err.message);
    }
}
