//! `vett review ...` (and the small PR and issue edits, `vett pr ready` etc.) against an in-process daemon wired with the testkit fakes (forge, git,
//! store and review agent). The real `vett` binary talks to it over the daemon's socket, so
//! these tests cover argument parsing, exit codes, output and the editor flow, but not `gh`
//! or `claude` themselves (those have their own adapter tests).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use assert_cmd::Command;
use serde_json::{Value, json};
use vett_api::routes;
use vett_core::review::{DraftComment, ReviewDraft, ReviewOutcome, Severity, Side, Verdict};
use vett_daemon::agent::{AgentLocator, FixedAgent, MissingAgent, missing};
use vett_daemon::config::Config;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
use vett_testkit::builders::{repo_info, review_request};
use vett_testkit::fakes::{
    FakeForge, FakeLoad, FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

const PR7: &str = "https://github.com/acme/widget/pull/7";

struct Fixture {
    home: tempfile::TempDir,
    repo: PathBuf,
    rt: tokio::runtime::Runtime,
    client: vett_client::Client,
    forge: Arc<FakeForge>,
    agent: Arc<FakeReviewAgent>,
    vcs: Arc<FakeVcs>,
}

fn fixture() -> Fixture {
    fixture_with(None)
}

fn fixture_with(locator: Option<Arc<dyn AgentLocator>>) -> Fixture {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let root = std::fs::canonicalize(home.path()).unwrap();
    let repo = root.join("widget");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(root.join("user")).unwrap();

    let agent = Arc::new(FakeReviewAgent::default());
    let locator = locator.unwrap_or_else(|| Arc::new(FixedAgent(agent.clone())));
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    let repo_str = repo.display().to_string();
    vcs.add_repo(&repo_str, repo_info(&repo_str, Some("acme/widget")));
    vcs.set_pr_head(&repo_str, 7, "head-7");
    forge.add_review_request(review_request("acme/widget", 7, "2026-11-20T00:00:00Z"));

    let rt = tokio::runtime::Runtime::new().unwrap();
    let paths = Paths::from_home(&root);
    let socket = paths.socket();
    // A clock ahead of real time: a run queued by the test is never "before the request".
    let later = (jiff::Timestamp::now() + Duration::from_secs(3600)).to_string();
    let _guard = rt.enter();
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        workflows: store.clone(),
        steps: None,
        builds: store.clone(),
        reviews: store.clone(),
        agent: locator,
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::at(&later)),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(vett_testkit::fakes::FakeInhibitor::default()),
        processes: Arc::new(vett_testkit::fakes::FakeProcesses::default()),
        notifier: Arc::new(vett_testkit::fakes::FakeNotifier::default()),
        state: store.clone(),
        costs: store.clone(),
        remotes: Arc::new(|_, _| unreachable!("no remotes configured")),
        releases: Arc::new(vett_testkit::fakes::FakeReleases::default()),
    };
    let state = AppState::new(ports, paths, Config::default()).unwrap();
    let app = vett_daemon::app(state);
    vett_paths::ensure_private_dir(socket.parent().unwrap()).unwrap();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = vett_client::Client::new(socket);
    let registered: vett_api::ProjectDto = rt
        .block_on(client.post(
            routes::PROJECTS,
            &vett_api::RegisterProjectReq {
                path: repo_str.clone(),
            },
        ))
        .unwrap();
    assert_eq!(registered.repo, "acme/widget");
    Fixture {
        home,
        repo,
        rt,
        client,
        forge,
        agent,
        vcs,
    }
}

fn draft() -> ReviewDraft {
    let comment = |line, body: &str, severity, included| DraftComment {
        path: "src/lib.rs".into(),
        line,
        side: Side::Right,
        body: body.into(),
        severity,
        included,
    };
    ReviewDraft {
        verdict: Verdict::RequestChanges,
        summary: "Two problems.".into(),
        comments: vec![
            comment(3, "This panics on empty input.", Severity::Major, true),
            comment(9, "Typo in a name.", Severity::Nit, false),
        ],
    }
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

impl Fixture {
    fn vett(&self) -> Command {
        let mut cmd = Command::cargo_bin("vett").unwrap();
        let user = self.home.path().join("user");
        cmd.env("VETT_HOME", self.home.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", user.join(".config"))
            .env("VETT_NO_AUTOSTART", "1")
            .env_remove("VETT_RUNTIME_DIR")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .current_dir(&self.repo)
            .timeout(Duration::from_secs(30));
        cmd
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.vett().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not one JSON document ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (out.status.code().unwrap(), value)
    }

    /// Waits until the run is in `state`.
    fn wait_state(&self, id: &str, state: &str) -> Value {
        self.rt.block_on(async {
            for _ in 0..500 {
                let run = self.client.review(id).await.unwrap();
                if run.state == state {
                    return serde_json::to_value(run).unwrap();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("review {id} never reached {state}");
        })
    }

    /// Starts PR 7 through the CLI and lets the fake agent draft it. Returns the id.
    fn drafted(&self) -> String {
        let (code, runs) = self.json(&["review", "start", "acme/widget#7"]);
        assert_eq!(code, 0, "{runs}");
        let id = runs[0]["id"].as_str().unwrap().to_string();
        self.wait_state(&id, "running");
        let agent = self.agent.clone();
        self.rt.block_on(async move {
            for _ in 0..500 {
                if !agent.running().is_empty() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the agent never started");
        });
        self.agent.finish(PR7, ReviewOutcome::Drafted(draft()));
        self.wait_state(&id, "drafted");
        id
    }
}

#[test]
fn requests_lists_pull_requests_awaiting_review() {
    let f = fixture();
    let (code, doc) = f.json(&["review", "requests"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["items"][0]["number"], 7);
    assert_eq!(doc["items"][0]["repo"], "acme/widget");
    assert_eq!(doc["items"][0]["head_sha"], "head-7");
    assert!(doc["items"][0]["review"].is_null());

    let out = f.vett().args(["review", "requests"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        text.contains("acme/widget") && text.contains("PR 7"),
        "{text}"
    );
}

#[test]
fn start_by_number_slug_and_pending_as_json() {
    let f = fixture();
    // `N` uses the project of the current directory (registered on first use).
    let (code, runs) = f.json(&["review", "start", "7", "--effort", "high"]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["repo"], "acme/widget");
    assert_eq!(runs[0]["number"], 7);
    assert_eq!(runs[0]["effort"], "high");
    assert_eq!(runs[0]["priority"], "high", "a named PR starts at high");
    let id = runs[0]["id"].as_str().unwrap().to_string();

    // The same PR by slug returns the same run.
    let (code, again) = f.json(&["review", "start", "acme/widget#7"]);
    assert_eq!(code, 0, "{again}");
    assert_eq!(again[0]["id"], id.as_str());

    // `N` with --project, and --pending (the request is old enough for 1h).
    let (code, again) = f.json(&["review", "start", "7", "--project", "widget"]);
    assert_eq!((code, &again[0]["id"]), (0, &json!(id)));
    let (code, pending) = f.json(&["review", "start", "--pending", "--older-than", "1h"]);
    assert_eq!(code, 0, "{pending}");
    assert_eq!(pending[0]["id"], id.as_str());

    let (code, listed) = f.json(&["review", "list", "--state", "queued,running"]);
    assert_eq!(code, 0);
    assert_eq!(listed.as_array().unwrap().len(), 1);
}

#[test]
fn start_takes_a_queue_priority() {
    let f = fixture();
    let (code, runs) = f.json(&["review", "start", "7", "--priority", "urgent"]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs[0]["priority"], "urgent");
    let out = f
        .vett()
        .args(["review", "start", "7", "--priority", "soon"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn pending_starts_queue_at_normal_priority() {
    let f = fixture();
    let (code, pending) = f.json(&["review", "start", "--pending"]);
    assert_eq!(code, 0, "{pending}");
    assert_eq!(pending[0]["priority"], "normal");
}

#[test]
fn start_human_output_marks_deduplicated_runs() {
    let f = fixture();
    let id = f.drafted();
    let out = f
        .vett()
        .args(["review", "start", "acme/widget#7"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("deduplicated: already exists"), "{text}");
    assert!(text.contains(&id[id.len() - 8..]), "{text}");
    assert!(text.contains("Started 0, deduplicated 1"), "{text}");
}

#[test]
fn start_usage_and_unknown_pr_exit_codes() {
    let f = fixture();
    let (code, doc) = f.json(&["review", "start", "not-a-pr"]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")));
    let (code, doc) = f.json(&["review", "start"]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")));
    let (code, doc) = f.json(&["review", "start", "99", "--project", "widget"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );
    let (code, doc) = f.json(&["review", "show", "deadbeef"]);
    assert_eq!((code, &doc["error"]["code"]), (3, &json!("not_found")));
}

#[test]
fn start_without_claude_exits_5() {
    let f = fixture_with(Some(Arc::new(MissingAgent(missing("claude", None)))));
    let (code, doc) = f.json(&["review", "start", "acme/widget#7"]);
    assert_eq!(code, 5, "{doc}");
    assert_eq!(doc["error"]["code"], "dependency_missing");
    assert!(doc["error"]["hint"].as_str().unwrap().contains("claude"));
}

#[test]
fn show_renders_the_draft() {
    let f = fixture();
    let id = f.drafted();
    let short = &id[id.len() - 8..];
    let out = f.vett().args(["review", "show", short]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("Verdict: ✘ request_changes"), "{text}");
    assert!(
        !text.contains('\u{1b}'),
        "no colour off a terminal: {text:?}"
    );
    let out = f.vett().args(["review", "list"]).output().unwrap();
    let list = String::from_utf8_lossy(&out.stdout);
    assert!(list.contains("drafted  ✘"), "{list}");
    assert!(!list.contains('\u{1b}'), "{list:?}");
    // --json is unchanged: no marker anywhere.
    let (_, doc) = f.json(&["review", "list"]);
    assert!(!doc.to_string().contains('✘'), "{doc}");
    assert!(text.contains("Two problems."), "{text}");
    assert!(text.contains("1. [x] major src/lib.rs:3 (right)"), "{text}");
    assert!(text.contains("2. [ ] nit src/lib.rs:9 (right)"), "{text}");
    assert!(
        text.contains("       This panics on empty input."),
        "{text}"
    );

    let (code, doc) = f.json(&["review", "show", short]);
    assert_eq!(code, 0);
    assert_eq!(
        doc["draft"]["comments"][0]["body"],
        "This panics on empty input."
    );
    assert_eq!(doc["state"], "drafted");
}

#[test]
fn post_refuses_without_yes_when_there_is_no_terminal() {
    let f = fixture();
    let id = f.drafted();
    let out = f.vett().args(["review", "post", &id]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("needs confirmation") && err.contains("--yes"),
        "{err}"
    );
    let (code, doc) = f.json(&["review", "post", &id]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")));
    assert_eq!(f.forge.posted().len(), 0, "nothing may be posted");
    assert_eq!(f.wait_state(&id, "drafted")["state"], "drafted");
}

#[test]
fn post_with_yes_prints_what_it_posts_and_posts_included_comments_only() {
    let f = fixture();
    let id = f.drafted();
    let out = f
        .vett()
        .args(["review", "post", &id, "--yes"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("Verdict: request_changes"), "{text}");
    assert!(text.contains("src/lib.rs:3 (right)"), "{text}");
    assert!(!text.contains("Typo in a name"), "{text}");
    let posted = f.forge.posted();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].2.comments.len(), 1);
    assert_eq!(f.wait_state(&id, "posted")["state"], "posted");

    // A second post is refused (exit 4), as JSON too.
    let (code, doc) = f.json(&["review", "post", &id, "--yes"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
}

#[test]
fn post_of_a_stale_head_exits_4_and_allow_stale_overrides() {
    let f = fixture();
    let id = f.drafted();
    f.forge.set_pr_head("acme/widget", 7, "head-8");
    let (code, doc) = f.json(&["review", "post", &id, "--yes"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("conflict")),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--allow-stale"),
        "{doc}"
    );
    assert_eq!(f.forge.posted().len(), 0);
    let (code, doc) = f.json(&["review", "post", &id, "--yes", "--allow-stale"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["state"], "posted");
}

#[test]
fn post_ambiguous_failure_is_shown_prominently() {
    let f = fixture();
    let id = f.drafted();
    f.forge.fail_next_post(
        vett_core::error::PortError::new(
            vett_core::error::PortErrorKind::Unavailable,
            "the review may already be posted on GitHub (timeout)",
        )
        .with_hint("check the PR"),
    );
    let out = f
        .vett()
        .args(["review", "post", &id, "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("THE REVIEW MAY ALREADY BE POSTED"), "{err}");
}

#[test]
fn edit_applies_what_the_editor_script_changes() {
    let f = fixture();
    let id = f.drafted();
    let editor = script(
        f.home.path(),
        "editor.sh",
        r#"perl -pi -e 's/^verdict = .*/verdict = "approve"/; s/^included = false/included = true/' "$1""#,
    );
    let out = f
        .vett()
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("2 included"));
    let (_, doc) = f.json(&["review", "show", &id]);
    assert_eq!(doc["draft"]["verdict"], "approve");
    assert_eq!(doc["draft"]["comments"][1]["included"], true);
    assert_eq!(doc["draft"]["summary"], "Two problems.");
}

#[test]
fn edit_prefers_visual_over_editor() {
    let f = fixture();
    let id = f.drafted();
    let visual = script(
        f.home.path(),
        "visual.sh",
        r#"perl -pi -e 's/^verdict = .*/verdict = "approve"/' "$1""#,
    );
    let editor = script(f.home.path(), "editor.sh", "exit 1");
    let out = f
        .vett()
        .env("VISUAL", &visual)
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        f.json(&["review", "show", &id]).1["draft"]["verdict"],
        "approve"
    );
}

#[test]
fn edit_with_a_comment_verdict_exits_2_and_keeps_a_copy() {
    let f = fixture();
    let id = f.drafted();
    let editor = script(
        f.home.path(),
        "editor.sh",
        r#"perl -pi -e 's/^verdict = .*/verdict = "comment"/' "$1""#,
    );
    let out = f
        .vett()
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("the edited draft is invalid"), "{err}");
    assert!(
        err.contains(
            "a review must approve or request changes; the comment verdict is not allowed"
        ),
        "{err}"
    );
    let kept = err
        .split("kept at ")
        .nth(1)
        .and_then(|s| s.split(';').next())
        .and_then(|s| s.lines().next())
        .unwrap_or_else(|| panic!("no kept path in {err}"))
        .trim();
    assert!(
        std::fs::read_to_string(kept)
            .unwrap()
            .contains("verdict = \"comment\"")
    );
    let _ = std::fs::remove_file(kept);
    assert_eq!(
        f.json(&["review", "show", &id]).1["draft"]["verdict"],
        "request_changes"
    );
}

#[test]
fn edit_without_changes_does_not_save() {
    let f = fixture();
    let id = f.drafted();
    let editor = script(f.home.path(), "editor.sh", "true");
    let before = f.json(&["review", "show", &id]).1;
    let out = f
        .vett()
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("No changes"));
    // Under --json the unchanged path is still exactly one document: the review.
    let json = f
        .vett()
        .env("EDITOR", &editor)
        .args(["--json", "review", "edit", &id])
        .output()
        .unwrap();
    assert!(json.status.success());
    let doc: Value = serde_json::from_slice(&json.stdout).expect("one JSON document");
    assert_eq!(doc["id"], id.as_str());
    assert_eq!(f.json(&["review", "show", &id]).1["draft"], before["draft"]);
}

#[test]
fn edit_with_an_unparsable_file_exits_2_and_keeps_a_copy() {
    let f = fixture();
    let id = f.drafted();
    let editor = script(
        f.home.path(),
        "editor.sh",
        r#"printf 'verdict = = "x"\n' > "$1""#,
    );
    let out = f
        .vett()
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("the edited draft is invalid"), "{err}");
    let kept = err
        .split("kept at ")
        .nth(1)
        .and_then(|s| s.split(';').next())
        .and_then(|s| s.lines().next())
        .unwrap_or_else(|| panic!("no kept path in {err}"))
        .trim();
    assert!(
        std::fs::read_to_string(kept)
            .unwrap()
            .contains("verdict = = ")
    );
    let _ = std::fs::remove_file(kept);
    // The stored draft is untouched.
    assert_eq!(
        f.json(&["review", "show", &id]).1["draft"]["verdict"],
        "request_changes"
    );
}

#[test]
fn edit_of_a_review_without_a_draft_is_refused() {
    let f = fixture();
    let (_, runs) = f.json(&["review", "start", "acme/widget#7"]);
    let id = runs[0]["id"].as_str().unwrap().to_string();
    let out = f.vett().args(["review", "edit", &id]).output().unwrap();
    assert_eq!(out.status.code(), Some(4));
}

#[test]
fn cancel_and_log() {
    let f = fixture();
    let (_, runs) = f.json(&["review", "start", "acme/widget#7"]);
    let id = runs[0]["id"].as_str().unwrap().to_string();
    f.wait_state(&id, "running");
    let (code, doc) = f.json(&["review", "log", &id]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["review"]["id"], id.as_str());
    assert!(doc["data"].is_string());
    let (code, doc) = f.json(&["review", "cancel", &id]);
    assert_eq!(code, 0, "{doc}");
    f.wait_state(&id, "cancelled");
    // Following a finished review returns at once.
    let out = f
        .vett()
        .args(["review", "log", &id, "--follow"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let (code, doc) = f.json(&["review", "cancel", &id]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
}

#[test]
fn delete_removes_ended_reviews_and_refuses_active_ones() {
    let f = fixture();
    let (_, runs) = f.json(&["review", "start", "acme/widget#7"]);
    let id = runs[0]["id"].as_str().unwrap().to_string();
    f.wait_state(&id, "running");
    let (code, doc) = f.json(&["review", "delete", &id]);
    assert_eq!(code, 4, "{doc}");
    assert_eq!(doc["error"]["hint"], "cancel it first, then delete it");
    f.json(&["review", "cancel", &id]);
    f.wait_state(&id, "cancelled");
    let out = f.vett().args(["review", "delete", &id]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.starts_with("Deleted review ") && text.contains("(cancelled)"),
        "{text}"
    );
    let (_, list) = f.json(&["review", "list"]);
    assert_eq!(list.as_array().map(Vec::len), Some(0), "{list}");
    let out = f.vett().args(["review", "delete"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "a review is required");

    // A drafted review: its draft goes, nothing is posted.
    let f = fixture();
    let id = f.drafted();
    let (code, doc) = f.json(&["review", "delete", &id[id.len() - 8..]]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc[0]["state"], "drafted");
    let (_, list) = f.json(&["review", "list"]);
    assert_eq!(list.as_array().map(Vec::len), Some(0), "{list}");
    assert_eq!(f.forge.posted().len(), 0);
}

#[test]
fn post_sends_the_previewed_draft_and_refuses_when_it_changed() {
    let f = fixture();
    let id = f.drafted();
    // The daemon refuses a post whose expected draft differs from the stored one.
    let mut shown: vett_api::ReviewDraftDto =
        f.rt.block_on(f.client.review(&id)).unwrap().draft.unwrap();
    shown.comments[1].included = true;
    let err =
        f.rt.block_on(f.client.post_review_expecting(&id, false, Some(&shown)))
            .unwrap_err();
    assert!(err.to_string().contains("draft changed"), "{err}");
    assert_eq!(f.forge.posted().len(), 0);
    // The exact draft goes through.
    shown.comments[1].included = false;
    f.rt.block_on(f.client.post_review_expecting(&id, false, Some(&shown)))
        .unwrap();
    assert_eq!(f.forge.posted().len(), 1);
}

// ---- review guides ----

const GUIDE: &str = ".claude/agents/pr-reviewer.md";

impl Fixture {
    fn with_guide(&self) {
        let dir = self.repo.join(".claude/agents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(self.repo.join(GUIDE), "---\nname: r\n---\n# Standards\n").unwrap();
        for n in 8..=11 {
            self.forge
                .add_review_request(review_request("acme/widget", n, "2026-11-20T00:00:00Z"));
        }
    }
}

impl Fixture {
    /// A second registered project, `acme/gadget`, with its own guide (32 bytes; widget's
    /// is 28) and a pending PR 21. Returns its root.
    fn gadget(&self) -> PathBuf {
        let repo = self.repo.parent().unwrap().join("gadget");
        std::fs::create_dir_all(repo.join(".claude/agents")).unwrap();
        std::fs::write(repo.join(GUIDE), "# Gadget standards, much longer\n").unwrap();
        let repo_str = repo.display().to_string();
        self.vcs
            .add_repo(&repo_str, repo_info(&repo_str, Some("acme/gadget")));
        self.vcs.set_pr_head(&repo_str, 21, "head-21");
        self.forge
            .add_review_request(review_request("acme/gadget", 21, "2026-11-20T00:00:00Z"));
        let _: vett_api::ProjectDto = self
            .rt
            .block_on(self.client.post(
                routes::PROJECTS,
                &vett_api::RegisterProjectReq { path: repo_str },
            ))
            .unwrap();
        repo
    }

    fn json_in(&self, dir: &Path, args: &[&str]) -> (i32, Value) {
        let out = self
            .vett()
            .current_dir(dir)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not one JSON document ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (out.status.code().unwrap(), value)
    }
}

#[test]
fn a_relative_guide_is_read_from_each_project_root_in_a_bulk_start() {
    let f = fixture();
    f.with_guide();
    f.gadget();
    // From inside widget, the same relative path names each project's own guide.
    let (code, runs) = f.json(&["review", "start", "--pending", "--guide", GUIDE]);
    assert_eq!(code, 0, "{runs}");
    let runs = runs.as_array().unwrap();
    let size = |repo: &str| {
        runs.iter()
            .find(|r| r["repo"] == repo)
            .unwrap_or_else(|| panic!("no run for {repo}: {runs:?}"))["guide"]
            .clone()
    };
    assert_eq!(size("acme/widget"), json!({ "path": GUIDE, "size": 12 }));
    assert_eq!(size("acme/gadget"), json!({ "path": GUIDE, "size": 32 }));
}

#[test]
fn a_relative_guide_typed_in_a_subdirectory_is_rebased_to_the_project_root() {
    let f = fixture();
    f.with_guide();
    let gadget = f.gadget();
    let src = f.repo.join("src");
    std::fs::create_dir(&src).unwrap();
    let typed = format!("../{GUIDE}");
    let (code, runs) = f.json_in(&src, &["review", "start", "8", "--guide", &typed]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs[0]["guide"], json!({ "path": GUIDE, "size": 12 }));
    // Another project's PR: relative to that project's root, not rebased.
    let (code, runs) = f.json_in(
        &src,
        &["review", "start", "acme/gadget#21", "--guide", GUIDE],
    );
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs[0]["guide"], json!({ "path": GUIDE, "size": 32 }));
    // `guide set` from a subdirectory remembers the root-relative path.
    let (code, doc) = f.json_in(&src, &["review", "guide", "set", &typed]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["remembered"],
        json!({ "mode": "always", "path": GUIDE })
    );
    // ... and from another project's directory with --project, as typed.
    let (code, doc) = f.json_in(
        &gadget,
        &["review", "guide", "set", GUIDE, "--project", "acme/widget"],
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["remembered"],
        json!({ "mode": "always", "path": GUIDE })
    );
}

#[test]
fn guide_subcommands_show_set_never_and_forget_as_json() {
    let f = fixture();
    f.with_guide();
    let (code, doc) = f.json(&["review", "guide"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["project"], "widget");
    assert_eq!(doc["candidates"][0]["path"], GUIDE);
    assert_eq!(doc["candidates"][0]["size"], 28);
    assert!(doc["remembered"].is_null());

    let (code, doc) = f.json(&["review", "guide", "set", GUIDE]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["remembered"],
        json!({ "mode": "always", "path": GUIDE })
    );
    // --project works after the subcommand too.
    let (code, doc) = f.json(&["review", "guide", "never", "--project", "acme/widget"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["remembered"], json!({ "mode": "never" }));
    let (code, doc) = f.json(&["review", "guide", "forget"]);
    assert_eq!(code, 0, "{doc}");
    assert!(doc["remembered"].is_null());

    std::fs::write(f.home.path().join("outside.md"), "x").unwrap();
    let (code, doc) = f.json(&["review", "guide", "set", "../outside.md"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (2, &json!("invalid")),
        "{doc}"
    );
    let (code, doc) = f.json(&["review", "guide", "set", "missing.md"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );

    let out = f.vett().args(["review", "guide"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains(GUIDE) && text.contains("Remembered: nothing"),
        "{text}"
    );
}

#[test]
fn start_with_guide_no_guide_and_without_a_terminal() {
    let f = fixture();
    f.with_guide();
    // No terminal, nothing remembered, a candidate exists: no prompt, no guide.
    let (code, runs) = f.json(&["review", "start", "7"]);
    assert_eq!(code, 0, "{runs}");
    assert!(runs[0]["guide"].is_null(), "{runs}");

    let (code, runs) = f.json(&["review", "start", "8", "--guide", GUIDE]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs[0]["guide"], json!({ "path": GUIDE, "size": 12 }));
    // Not remembered without a terminal to ask on.
    let (_, doc) = f.json(&["review", "guide"]);
    assert!(doc["remembered"].is_null(), "{doc}");

    // Remembered: used without asking, and said so on stderr only.
    let (code, _) = f.json(&["review", "guide", "set", GUIDE]);
    assert_eq!(code, 0);
    let out = f
        .vett()
        .args(["--json", "review", "start", "9"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let runs: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    assert_eq!(runs[0]["guide"]["path"], GUIDE);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("using review guide .claude/agents/pr-reviewer.md for widget (remembered"),
        "{stderr}"
    );

    let (code, runs) = f.json(&["review", "start", "10", "--no-guide"]);
    assert_eq!(code, 0, "{runs}");
    assert!(runs[0]["guide"].is_null(), "{runs}");
    let (code, doc) = f.json(&["review", "start", "11", "--guide", "x.md", "--no-guide"]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")), "{doc}");
    let (code, doc) = f.json(&["review", "start", "11", "--guide", "missing.md"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );

    // Human output marks the guide.
    let out = f.vett().args(["review", "list"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("GUIDE") && text.contains("pr-reviewer.md"),
        "{text}"
    );
}

// ---- bulk post ----

impl Fixture {
    /// Starts `acme/widget#n` (a pending PR at `head-n`) and lets the fake agent draft it.
    fn drafted_pr(&self, n: u64) -> String {
        self.drafted_in("acme/widget", n, &self.repo)
    }

    fn drafted_in(&self, repo: &str, n: u64, dir: &Path) -> String {
        if !(repo == "acme/widget" && n == 7) {
            self.forge
                .add_review_request(review_request(repo, n, "2026-11-20T00:00:00Z"));
            self.vcs
                .set_pr_head(&dir.display().to_string(), n, &format!("head-{n}"));
        }
        let (code, runs) = self.json(&["review", "start", &format!("{repo}#{n}")]);
        assert_eq!(code, 0, "{runs}");
        let id = runs[0]["id"].as_str().unwrap().to_string();
        self.wait_state(&id, "running");
        let url = format!("https://github.com/{repo}/pull/{n}");
        let agent = self.agent.clone();
        let wanted = url.clone();
        self.rt.block_on(async move {
            for _ in 0..500 {
                if agent.running().contains(&wanted) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the agent never started {wanted}");
        });
        self.agent.finish(&url, ReviewOutcome::Drafted(draft()));
        self.wait_state(&id, "drafted");
        id
    }

    fn posted_numbers(&self) -> Vec<u64> {
        let mut n: Vec<u64> = self.forge.posted().iter().map(|p| p.1).collect();
        n.sort_unstable();
        n
    }
}

fn result_of<'a>(doc: &'a Value, pr: &str) -> &'a Value {
    doc["results"]
        .as_array()
        .unwrap_or_else(|| panic!("no results: {doc}"))
        .iter()
        .find(|r| r["pr"] == pr)
        .unwrap_or_else(|| panic!("no result for {pr}: {doc}"))
}

#[test]
fn bulk_post_of_several_ids_posts_each_as_one_json_document() {
    let f = fixture();
    let a = f.drafted_pr(7);
    let b = f.drafted_pr(8);
    let (code, doc) = f.json(&["review", "post", &a, &b[b.len() - 8..], "--yes"]);
    assert_eq!(code, 0, "{doc}");
    let results = doc["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{doc}");
    assert_eq!(doc.as_object().unwrap().len(), 1, "only results: {doc}");
    for (r, (id, pr)) in results
        .iter()
        .zip([(&a, "acme/widget#7"), (&b, "acme/widget#8")])
    {
        assert_eq!(r["id"], id.as_str(), "{doc}");
        assert_eq!(r["pr"], pr, "{doc}");
        assert_eq!(r["outcome"], "posted", "{doc}");
        assert!(r["url"].as_str().unwrap().starts_with("https://"), "{doc}");
        assert!(r.get("error").is_none(), "{doc}");
    }
    assert_eq!(f.posted_numbers(), [7, 8]);
    // Only the included comment of each draft.
    assert!(f.forge.posted().iter().all(|p| p.2.comments.len() == 1));
}

#[test]
fn bulk_post_human_output_previews_each_review_compactly_then_reports() {
    let f = fixture();
    let a = f.drafted_pr(7);
    let b = f.drafted_pr(8);
    let out = f
        .vett()
        .args(["review", "post", &a, &b, "--yes"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("About to post 2 reviews"), "{text}");
    for n in [7, 8] {
        assert!(text.contains(&format!("acme/widget#{n}  PR {n}")), "{text}");
    }
    assert!(text.contains("✘ request_changes"), "{text}");
    assert!(text.contains("1 included comment"), "{text}");
    assert!(text.contains("Two problems."), "{text}");
    // Compact: no comment bodies.
    assert!(!text.contains("This panics on empty input."), "{text}");
    assert!(text.contains("vett review show"), "{text}");
    assert!(
        !text.contains('\u{1b}'),
        "no colour off a terminal: {text:?}"
    );
    assert!(text.contains("posted"), "{text}");
    assert!(text.contains("Posted 2 of 2"), "{text}");
}

#[test]
fn bulk_post_all_posts_every_drafted_run_and_project_narrows_it() {
    let f = fixture();
    let gadget = f.gadget();
    f.drafted_pr(7);
    f.drafted_pr(8);
    let g = f.drafted_in("acme/gadget", 21, &gadget);
    // A queued run is not part of --all.
    f.forge
        .add_review_request(review_request("acme/widget", 9, "2026-11-20T00:00:00Z"));
    let (code, _) = f.json(&["review", "start", "acme/widget#9"]);
    assert_eq!(code, 0);

    let (code, doc) = f.json(&[
        "review",
        "post",
        "--all",
        "--project",
        "acme/gadget",
        "--yes",
    ]);
    assert_eq!(code, 0, "{doc}");
    let results = doc["results"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{doc}");
    assert_eq!(results[0]["id"], g.as_str());
    assert_eq!(f.posted_numbers(), [21]);

    let (code, doc) = f.json(&["review", "post", "--all", "--yes"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["results"].as_array().unwrap().len(), 2, "{doc}");
    assert_eq!(f.posted_numbers(), [7, 8, 21]);

    // Nothing left: an empty report, success.
    let (code, doc) = f.json(&["review", "post", "--all", "--yes"]);
    assert_eq!((code, &doc), (0, &json!({ "results": [] })));
    let out = f
        .vett()
        .args(["review", "post", "--all", "--yes"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("No drafted reviews"));

    // An unknown project is not found.
    let (code, doc) = f.json(&["review", "post", "--all", "--project", "nope", "--yes"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );
}

#[test]
fn bulk_post_skips_a_stale_review_and_posts_the_others() {
    let f = fixture();
    let ids: Vec<String> = [7, 8, 9].iter().map(|n| f.drafted_pr(*n)).collect();
    f.forge.set_pr_head("acme/widget", 8, "head-8b");
    let mut args = vec!["review", "post", "--yes"];
    args.extend(ids.iter().map(String::as_str));
    let (code, doc) = f.json(&args);
    assert_eq!(code, 4, "{doc}");
    assert_eq!(result_of(&doc, "acme/widget#7")["outcome"], "posted");
    assert_eq!(result_of(&doc, "acme/widget#9")["outcome"], "posted");
    let stale = result_of(&doc, "acme/widget#8");
    assert_eq!(stale["outcome"], "stale", "{doc}");
    assert!(stale.get("url").is_none(), "{doc}");
    assert_eq!(stale["error"]["code"], "conflict", "{doc}");
    assert!(
        stale["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--allow-stale"),
        "{doc}"
    );
    assert_eq!(f.posted_numbers(), [7, 9]);
    assert_eq!(f.wait_state(&ids[1], "drafted")["state"], "drafted");

    // Human: the stale one is named with its way out.
    f.forge.set_pr_head("acme/widget", 8, "head-8c");
    let out = f
        .vett()
        .args(["review", "post", "--yes", &ids[1], &ids[1]])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("stale"), "{text}");
    assert!(text.contains("--allow-stale"), "{text}");
    assert!(
        text.contains("About to post 1 review"),
        "same id once: {text}"
    );

    // A posted review named again: refused before anything is posted.
    let (code, doc) = f.json(&["review", "post", "--yes", &ids[1], &ids[0]]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    // --allow-stale posts it.
    let (code, doc) = f.json(&["review", "post", "--yes", "--allow-stale", "--all"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(result_of(&doc, "acme/widget#8")["outcome"], "posted");
    assert_eq!(f.posted_numbers(), [7, 8, 9]);
}

fn maybe_posted() -> vett_core::error::PortError {
    vett_core::error::PortError::new(
        vett_core::error::PortErrorKind::Unavailable,
        "the review may already be posted on GitHub (timeout)",
    )
    .with_hint("check the PR")
}

#[test]
fn bulk_post_reports_an_ambiguous_post_prominently_and_exits_7() {
    let f = fixture();
    // All drafted first: a human-mode `vett` stops the fixture daemon's workers afterwards
    // (it is a different build), so no review could be drafted later.
    let ids: Vec<String> = (7..=11).map(|n| f.drafted_pr(n)).collect();
    f.forge.fail_next_post(maybe_posted());
    let (code, doc) = f.json(&["review", "post", "--yes", &ids[0], &ids[1]]);
    assert_eq!(code, 7, "{doc}");
    let r = result_of(&doc, "acme/widget#7");
    assert_eq!(r["outcome"], "ambiguous", "{doc}");
    assert!(r.get("url").is_none(), "{doc}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("THE REVIEW MAY ALREADY BE POSTED"),
        "{doc}"
    );
    assert_eq!(result_of(&doc, "acme/widget#8")["outcome"], "posted");
    assert_eq!(f.posted_numbers(), [8], "never retried");

    // One id: the single post's error envelope, as before.
    f.forge.fail_next_post(maybe_posted());
    let (code, doc) = f.json(&["review", "post", "--yes", &ids[2]]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (7, &json!("unavailable")),
        "{doc}"
    );

    // Human: a line per review, then the ambiguous one again on stderr.
    f.forge.fail_next_post(maybe_posted());
    let out = f
        .vett()
        .args(["review", "post", "--yes", &ids[3], &ids[4]])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7));
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("AMBIGUOUS"), "{text}");
    assert!(text.contains("1 may already be posted"), "{text}");
    assert!(err.contains("THE REVIEW MAY ALREADY BE POSTED"), "{err}");
    assert!(err.contains("acme/widget#10"), "{err}");
    assert_eq!(f.posted_numbers(), [8, 11]);
}

#[test]
fn bulk_post_refuses_without_yes_when_there_is_no_terminal() {
    let f = fixture();
    let a = f.drafted_pr(7);
    let b = f.drafted_pr(8);
    let out = f.vett().args(["review", "post", &a, &b]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("needs confirmation") && err.contains("--yes"),
        "{err}"
    );
    let (code, doc) = f.json(&["review", "post", "--all"]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")), "{doc}");
    assert!(f.forge.posted().is_empty(), "nothing may be posted");
}

#[test]
fn bulk_post_checks_every_target_before_posting_anything() {
    let f = fixture();
    let a = f.drafted_pr(7);
    let (_, runs) = f.json(&["review", "start", "acme/widget#7", "--no-guide"]);
    assert_eq!(runs[0]["id"], a.as_str(), "deduplicated");
    f.forge
        .add_review_request(review_request("acme/widget", 9, "2026-11-20T00:00:00Z"));
    let (_, runs) = f.json(&["review", "start", "acme/widget#9"]);
    let queued = runs[0]["id"].as_str().unwrap().to_string();
    let (code, doc) = f.json(&["review", "post", "--yes", &a, &queued]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    let (code, doc) = f.json(&["review", "post", "--yes", &a, "deadbeef"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );
    assert_eq!(f.forge.posted().len(), 0);
}

#[test]
fn bulk_post_usage_errors() {
    let f = fixture();
    for args in [
        &["review", "post"][..],
        &["review", "post", "abcd", "--all"],
        &["review", "post", "abcd", "--project", "widget"],
    ] {
        let (code, doc) = f.json(args);
        assert_eq!(
            (code, &doc["error"]["code"]),
            (2, &json!("usage")),
            "{args:?}: {doc}"
        );
    }
}

/// Runs `vett args...` on a pseudo-terminal (util-linux `script`), typing `input`.
fn on_a_terminal(f: &Fixture, args: &[&str], input: &str) -> Option<(i32, String)> {
    if std::process::Command::new("script")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: no `script` to provide a terminal");
        return None;
    }
    let bin = assert_cmd::cargo::cargo_bin("vett");
    let line = std::iter::once(bin.display().to_string())
        .chain(args.iter().map(|a| (*a).to_string()))
        .map(|a| format!("'{a}'"))
        .collect::<Vec<_>>()
        .join(" ");
    // The answer is typed once the prompt is up.
    let shell = format!("(sleep 2; printf '{input}') | script -qec \"{line}\" /dev/null");
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(shell)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("VETT_HOME", f.home.path())
        .env("HOME", f.home.path().join("user"))
        .env("VETT_NO_AUTOSTART", "1")
        .env("TERM", "xterm")
        .env("NO_COLOR", "1")
        .current_dir(&f.repo)
        .output()
        .unwrap();
    Some((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    ))
}

#[test]
fn bulk_post_asks_once_and_declining_posts_nothing() {
    let f = fixture();
    let a = f.drafted_pr(7);
    let b = f.drafted_pr(8);
    let Some((code, text)) = on_a_terminal(&f, &["review", "post", &a, &b], "n") else {
        return;
    };
    assert!(text.contains("Post 2 reviews to GitHub?"), "{text}");
    assert!(text.contains("declined"), "{text}");
    assert_eq!(code, 4, "{text}");
    assert_eq!(f.forge.posted().len(), 0);

    let Some((code, text)) = on_a_terminal(&f, &["review", "post", "--all"], "y") else {
        return;
    };
    assert_eq!(code, 0, "{text}");
    assert_eq!(text.matches("About to post").count(), 1, "{text}");
    assert_eq!(
        text.matches("to GitHub? [y/N]").count(),
        1,
        "one question: {text}"
    );
    assert_eq!(f.posted_numbers(), [7, 8]);
}

/// Waits for a file a detached process writes.
fn wait_file(path: &Path) -> String {
    for _ in 0..500 {
        if let Ok(text) = std::fs::read_to_string(path)
            && !text.is_empty()
        {
            return text;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{} was never written", path.display());
}

#[test]
fn config_lists_sets_gets_and_unsets_as_json() {
    let f = fixture();
    let (code, all) = f.json(&["config", "list"]);
    assert_eq!(code, 0, "{all}");
    assert_eq!(all["scope"], "global");
    assert!(all["settings"].as_array().unwrap().len() > 20);

    let (code, set) = f.json(&["config", "set", "review.max_comments", "12"]);
    assert_eq!(code, 0, "{set}");
    assert_eq!(
        (&set["value"], &set["source"]),
        (&json!(12), &json!("global"))
    );
    let (code, set) = f.json(&[
        "config",
        "set",
        "apps.editor",
        "code --wait",
        "--project",
        "widget",
    ]);
    assert_eq!(code, 0, "{set}");
    assert_eq!(set["source"], "project");
    let (code, got) = f.json(&["config", "get", "apps.editor", "--project", "acme/widget"]);
    assert_eq!(code, 0, "{got}");
    assert_eq!(got["value"], "code --wait");
    let (code, got) = f.json(&["config", "get", "apps.editor"]);
    assert_eq!(code, 0, "{got}");
    assert!(got["value"].is_null(), "{got}");
    assert!(got["default_hint"].as_str().unwrap().contains("EDITOR"));
    let (code, files) = f.json(&["config", "set", "context.planning", "docs/a.md,docs/b.md"]);
    assert_eq!(code, 0, "{files}");
    assert_eq!(files["value"], json!(["docs/a.md", "docs/b.md"]));

    let (code, unset) = f.json(&["config", "unset", "review.max_comments"]);
    assert_eq!(code, 0, "{unset}");
    assert_eq!(
        (&unset["value"], &unset["source"]),
        (&json!(30), &json!("system"))
    );

    for bad in [
        vec!["config", "set", "agent.review.effort", "huge"],
        vec!["config", "set", "no.such.key", "1"],
        vec!["config", "get", "no.such.key"],
        vec!["config", "set", "review.max_comments", "0"],
    ] {
        let (code, err) = f.json(&bad);
        assert_ne!(code, 0, "{bad:?}: {err}");
        assert_eq!(err["error"]["code"], "invalid", "{bad:?}: {err}");
    }

    let out = f.vett().args(["config", "list"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        text.contains("[reviews]") && text.contains("review.max_comments"),
        "{text}"
    );
    assert!(text.contains("(system)"), "{text}");
}

#[test]
fn start_flags_override_the_review_profile() {
    let f = fixture();
    // Through the client: a first `vett` command on an idle daemon of another build (this
    // in-process one) asks it to stop, and it would then start no review.
    f.rt.block_on(
        f.client
            .set_setting("agent.review.model", None, json!("haiku")),
    )
    .unwrap();
    let (code, runs) = f.json(&[
        "review",
        "start",
        "acme/widget#7",
        "--model",
        "opus",
        "--effort",
        "max",
    ]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(
        (&runs[0]["model"], &runs[0]["effort"]),
        (&json!("opus"), &json!("max"))
    );
    let id = runs[0]["id"].as_str().unwrap().to_string();
    f.wait_state(&id, "running");
    let spec = f.agent.started()[0].clone();
    assert_eq!(spec.model.as_deref(), Some("opus"));
    assert_eq!(spec.effort, vett_core::review::Effort::Max);
}

#[test]
fn a_posted_review_opens_in_the_browser_setting_split_into_words() {
    let f = fixture();
    let id = f.drafted();
    let record = f.home.path().join("browser-argv");
    let browser = script(
        f.home.path(),
        "my browser.sh",
        &format!(
            "printf '%s\\n' \"$@\" > '{0}.tmp' && mv '{0}.tmp' '{0}'",
            record.display()
        ),
    );
    let command = format!("'{}' --new-tab", browser.display());
    for (key, value) in [
        ("apps.browser", command.as_str()),
        ("open_in_browser.after_review_post", "true"),
    ] {
        let (code, doc) = f.json(&["config", "set", key, value]);
        assert_eq!(code, 0, "{doc}");
    }
    let (code, doc) = f.json(&["review", "post", &id, "--yes"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(wait_file(&record), format!("--new-tab\n{PR7}\n"));
}

#[test]
fn edit_runs_the_editor_setting_without_a_shell() {
    let f = fixture();
    let id = f.drafted();
    let seen = f.home.path().join("editor-args");
    let editor = script(
        f.home.path(),
        "editor.sh",
        &format!(
            "printf '%s\\n' \"$1\" > '{}'\nperl -pi -e 's/^verdict = .*/verdict = \"approve\"/' \"$2\"",
            seen.display()
        ),
    );
    let (code, doc) = f.json(&[
        "config",
        "set",
        "apps.editor",
        &format!("{} '--a flag; rm -rf x'", editor.display()),
    ]);
    assert_eq!(code, 0, "{doc}");
    let out = f
        .vett()
        .env("EDITOR", "false")
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        "--a flag; rm -rf x\n"
    );
    assert_eq!(
        f.json(&["review", "show", &id]).1["draft"]["verdict"],
        "approve"
    );
}

#[test]
fn a_review_records_its_cost_and_the_daily_cap_refuses_new_starts_unless_forced() {
    let f = fixture();
    f.agent.report_usage(Some(vett_core::cost::AgentUsage {
        model: Some("claude-opus-4-5".into()),
        input_tokens: Some(1200),
        output_tokens: Some(300),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(40),
        cost_micros: 2_500_000,
    }));
    let id = f.drafted();
    let run = f.wait_state(&id, "drafted");
    assert_eq!(run["cost_usd"], json!(2.5), "{run}");
    let out = f.vett().args(["review", "show", &id]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("  cost:   $2.50"), "{text}");

    let (code, report) = f.json(&["cost", "--since", "7d", "--by", "action"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["by"], "action");
    assert_eq!(report["rows"][0]["key"], "review");
    assert_eq!(report["rows"][0]["calls"], 1);
    assert_eq!(report["total"]["cost_usd"], json!(2.5));
    assert_eq!(report["total"]["input_tokens"], 1200);
    assert_eq!(report["cap"]["cap_usd"], Value::Null);
    assert!(report["note"].as_str().unwrap().contains("not tracked"));
    let (_, by_model) = f.json(&["cost", "--by", "model", "--project", "widget"]);
    assert_eq!(by_model["rows"][0]["key"], "claude-opus-4-5", "{by_model}");
    let (code, bad) = f.json(&["cost", "--since", "soon"]);
    assert_eq!(
        (code, &bad["error"]["code"]),
        (2, &json!("invalid")),
        "{bad}"
    );

    // Human output: the table, the total and the untracked note.
    let out = f.vett().args(["cost"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("review") && text.contains("total"), "{text}");
    assert!(text.contains("$2.50"), "{text}");
    assert!(text.contains("note: interactive sessions"), "{text}");

    // Past the cap: refused (exit 4) with the message, unless forced.
    let (code, _) = f.json(&["config", "set", "cost.daily_cap_usd", "2"]);
    assert_eq!(code, 0);
    f.vcs
        .set_pr_head(&f.repo.display().to_string(), 8, "head-8");
    f.forge
        .add_review_request(review_request("acme/widget", 8, "2026-11-20T00:00:00Z"));
    let (code, doc) = f.json(&["review", "start", "acme/widget#8"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    assert_eq!(
        doc["error"]["message"],
        "daily cost cap $2.00 reached (spent $2.50); raise cost.daily_cap_usd or wait until midnight"
    );
    let (code, runs) = f.json(&["review", "start", "acme/widget#8", "--force-over-cap"]);
    assert_eq!(code, 0, "{runs}");
    assert_eq!(runs[0]["number"], 8);
    let (_, report) = f.json(&["cost"]);
    assert_eq!(report["cap"]["level"], "reached", "{report}");
}

#[test]
fn retry_restarts_a_cancelled_review_with_its_settings() {
    let f = fixture();
    let (_, runs) = f.json(&[
        "review",
        "start",
        "acme/widget#7",
        "--effort",
        "high",
        "--priority",
        "urgent",
        "--no-guide",
    ]);
    let id = runs[0]["id"].as_str().unwrap().to_string();
    f.wait_state(&id, "running");

    // Still running: nothing to retry.
    let (code, doc) = f.json(&["review", "retry", &id]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("review log")
    );

    f.json(&["review", "cancel", &id]);
    f.wait_state(&id, "cancelled");
    let (code, again) = f.json(&["review", "retry", &id[id.len() - 8..]]);
    assert_eq!(code, 0, "{again}");
    assert_ne!(again[0]["id"], id.as_str());
    assert_eq!(again[0]["number"], 7);
    assert_eq!(again[0]["effort"], "high");
    assert_eq!(again[0]["priority"], "urgent");
}

#[test]
fn a_review_too_large_for_one_agent_is_retried_with_as_many_as_it_takes() {
    let f = fixture();
    let (_, runs) = f.json(&["review", "start", "acme/widget#7"]);
    let id = runs[0]["id"].as_str().unwrap().to_string();
    f.wait_state(&id, "running");
    let agent = f.agent.clone();
    f.rt.block_on(async move {
        for _ in 0..500 {
            if !agent.running().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the agent never started");
    });
    f.agent.finish(
        PR7,
        ReviewOutcome::TooLarge(vett_core::review::TooLarge {
            diff_bytes: 19 * 1024 * 1024,
            limit_bytes: 8 * 1024 * 1024,
            agents: 3,
        }),
    );
    let failed = f.wait_state(&id, "failed");
    assert_eq!(failed["too_large"]["agents"], 3, "{failed}");
    let short = &id[id.len() - 8..];
    let out = f.vett().args(["review", "show", short]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains(&format!(
            "next:   review it with 3 agents: vett review retry {short} --agents 3"
        )),
        "{text}"
    );

    // Without a terminal to ask in, it says how many agents to pass.
    let (code, doc) = f.json(&["review", "retry", short]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    assert_eq!(
        doc["error"]["hint"],
        format!("to review it with 3 agents: `vett review retry {short} --agents 3`")
    );
    let (code, doc) = f.json(&["review", "retry", short, "--agents", "9"]);
    assert_eq!(code, 2, "{doc}");

    let (code, again) = f.json(&["review", "retry", short, "--agents", "3"]);
    assert_eq!(code, 0, "{again}");
    assert_eq!(again[0]["agents"], 3);
    assert_eq!(again[0].get("too_large"), None);
    let out = f
        .vett()
        .args(["review", "show", again[0]["short_id"].as_str().unwrap()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("  agents: up to 3"), "{text}");
}

#[test]
fn retry_refuses_a_draft() {
    let f = fixture();
    let id = f.drafted();
    let (code, doc) = f.json(&["review", "retry", &id]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (4, &json!("refused")),
        "{doc}"
    );
    assert!(
        doc["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("review show")
    );
}

#[test]
fn pr_ready_draft_labels_and_milestone() {
    use vett_core::forge::ItemState;
    use vett_testkit::builders::{label, milestone, pr};
    use vett_testkit::fakes::ForgeEdit;
    let f = fixture();
    let mut draft = pr(
        "acme/widget",
        7,
        "alice",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    );
    draft.is_draft = true;
    f.forge.add_pr(draft);
    f.forge.add_label(label("acme/widget", "bug"));
    f.forge.add_milestone(milestone("acme/widget", 1, "v2.1"));

    // `N` resolves to the current directory's project.
    let (code, doc) = f.json(&["pr", "ready", "7"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["repo"], "acme/widget");
    assert_eq!(doc["change"], "draft");
    assert_eq!(doc["draft"], false);
    let out = f
        .vett()
        .args(["pr", "draft", "acme/widget#7"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("acme/widget#7 is now a draft"), "{text}");

    let (code, doc) = f.json(&["pr", "label", "7", "--add", "bug"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["add"], json!(["bug"]));
    let (code, doc) = f.json(&["issue", "milestone", "7", "v2.1"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["kind"], "issue");
    let (code, doc) = f.json(&["pr", "milestone", "7", "--none"]);
    assert_eq!(code, 0, "{doc}");
    assert!(doc["milestone"].is_null(), "{doc}");

    let edits = f.forge.edits();
    assert!(
        matches!(
            edits[0],
            ForgeEdit::Draft {
                number: 7,
                draft: false,
                ..
            }
        ),
        "{edits:?}"
    );
    assert!(
        matches!(
            edits[1],
            ForgeEdit::Draft {
                number: 7,
                draft: true,
                ..
            }
        ),
        "{edits:?}"
    );
    assert_eq!(edits.len(), 5, "{edits:?}");

    // Usage errors: nothing to change, an unknown label, no milestone given, a bad ref.
    let (code, doc) = f.json(&["pr", "label", "7"]);
    assert_eq!((code, &doc["error"]["code"]), (2, &json!("usage")), "{doc}");
    let (code, doc) = f.json(&["pr", "label", "7", "--add", "nope"]);
    assert_eq!(code, 2, "{doc}");
    let (code, doc) = f.json(&["issue", "milestone", "7"]);
    assert_eq!(code, 2, "{doc}");
    let (code, doc) = f.json(&["issue", "label", "x7", "--add", "bug"]);
    assert_eq!(code, 2, "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("an issue"),
        "{doc}"
    );
    let (code, doc) = f.json(&["pr", "ready", "99"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );
}

#[test]
fn open_and_print_urls_of_prs_issues_and_reviews() {
    let f = fixture();
    let (code, doc) = f.json(&["pr", "open", "7", "--print"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["url"], PR7);
    assert_eq!(doc["opened"], false);
    let out = f
        .vett()
        .args(["issue", "open", "acme/widget#12", "--print"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "https://github.com/acme/widget/issues/12\n"
    );

    let record = f.home.path().join("browser-argv");
    let browser = script(
        f.home.path(),
        "browser.sh",
        &format!(
            "printf '%s\\n' \"$@\" > '{0}.tmp' && mv '{0}.tmp' '{0}'",
            record.display()
        ),
    );
    let (code, doc) = f.json(&[
        "config",
        "set",
        "apps.browser",
        &browser.display().to_string(),
    ]);
    assert_eq!(code, 0, "{doc}");
    let (_, runs) = f.json(&["review", "start", "acme/widget#7"]);
    let id = runs[0]["short_id"].as_str().unwrap().to_string();
    let (code, doc) = f.json(&["review", "open", &id]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["opened"], true);
    assert_eq!(wait_file(&record), format!("{PR7}\n"));
}

#[test]
fn list_filters_by_project() {
    let f = fixture();
    f.json(&["review", "start", "acme/widget#7"]);
    for selector in ["widget", "acme/widget", "."] {
        let (code, runs) = f.json(&["review", "list", "--project", selector]);
        assert_eq!(code, 0, "{runs}");
        assert_eq!(runs.as_array().unwrap().len(), 1, "{selector}: {runs}");
    }
    let (code, doc) = f.json(&["review", "list", "--project", "nope"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &json!("not_found")),
        "{doc}"
    );
}

#[test]
fn checkout_creates_a_review_task_at_the_pr_head_once() {
    let f = fixture();
    let (code, task) = f.json(&["review", "checkout", "7"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["slug"], "review-7");
    assert_eq!(task["kind"], "review");
    assert_eq!(task["pr_number"], 7);
    assert_eq!(task["branch"], "chore/review-7");

    let again = f
        .vett()
        .args(["review", "checkout", "acme/widget#7"])
        .output()
        .unwrap();
    assert!(!again.status.success());
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(
        stderr.contains("vett task abandon review-7 --remove-worktree"),
        "{stderr}"
    );
}
