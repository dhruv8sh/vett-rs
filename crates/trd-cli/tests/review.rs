//! `trd review ...` against an in-process daemon wired with the testkit fakes (forge, git,
//! store and review agent). The real `trd` binary talks to it over the daemon's socket, so
//! these tests cover argument parsing, exit codes, output and the editor flow, but not `gh`
//! or `claude` themselves (those have their own adapter tests).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use assert_cmd::Command;
use serde_json::{Value, json};
use trd_api::routes;
use trd_core::review::{DraftComment, ReviewDraft, ReviewOutcome, Severity, Side, Verdict};
use trd_daemon::agent::{AgentLocator, FixedAgent, MissingAgent, missing_claude};
use trd_daemon::config::Config;
use trd_daemon::state::{AppState, Ports};
use trd_paths::Paths;
use trd_testkit::builders::{repo_info, review_request};
use trd_testkit::fakes::{
    FakeForge, FakeLoad, FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

const PR7: &str = "https://github.com/acme/widget/pull/7";

struct Fixture {
    home: tempfile::TempDir,
    repo: PathBuf,
    rt: tokio::runtime::Runtime,
    client: trd_client::Client,
    forge: Arc<FakeForge>,
    agent: Arc<FakeReviewAgent>,
    vcs: Arc<FakeVcs>,
}

fn fixture() -> Fixture {
    fixture_with(None)
}

fn fixture_with(locator: Option<Arc<dyn AgentLocator>>) -> Fixture {
    let home = tempfile::Builder::new()
        .prefix("trd")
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
        builds: store.clone(),
        reviews: store.clone(),
        agent: locator,
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::at(&later)),
        ids: Arc::new(SeqIds::default()),
    };
    let state = AppState::new(ports, paths, Config::default()).unwrap();
    let app = trd_daemon::app(state);
    trd_paths::ensure_private_dir(socket.parent().unwrap()).unwrap();
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = trd_client::Client::new(socket);
    let registered: trd_api::ProjectDto = rt
        .block_on(client.post(
            routes::PROJECTS,
            &trd_api::RegisterProjectReq {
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
    fn trd(&self) -> Command {
        let mut cmd = Command::cargo_bin("trd").unwrap();
        let user = self.home.path().join("user");
        cmd.env("TRD_HOME", self.home.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", user.join(".config"))
            .env("TRD_NO_AUTOSTART", "1")
            .env_remove("TRD_RUNTIME_DIR")
            .env_remove("VISUAL")
            .env_remove("EDITOR")
            .current_dir(&self.repo)
            .timeout(Duration::from_secs(30));
        cmd
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.trd().arg("--json").args(args).output().unwrap();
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

    let out = f.trd().args(["review", "requests"]).output().unwrap();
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
fn start_human_output_marks_deduplicated_runs() {
    let f = fixture();
    let id = f.drafted();
    let out = f
        .trd()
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
    let f = fixture_with(Some(Arc::new(MissingAgent(missing_claude(None)))));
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
    let out = f.trd().args(["review", "show", short]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    assert!(text.contains("Verdict: ✘ request_changes"), "{text}");
    assert!(
        !text.contains('\u{1b}'),
        "no colour off a terminal: {text:?}"
    );
    let out = f.trd().args(["review", "list"]).output().unwrap();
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
    let out = f.trd().args(["review", "post", &id]).output().unwrap();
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
        .trd()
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
        trd_core::error::PortError::new(
            trd_core::error::PortErrorKind::Unavailable,
            "the review may already be posted on GitHub (timeout)",
        )
        .with_hint("check the PR"),
    );
    let out = f
        .trd()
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
        r#"sed -i -e 's/^verdict = .*/verdict = "approve"/' -e 's/^included = false/included = true/' "$1""#,
    );
    let out = f
        .trd()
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
        r#"sed -i 's/^verdict = .*/verdict = "approve"/' "$1""#,
    );
    let editor = script(f.home.path(), "editor.sh", "exit 1");
    let out = f
        .trd()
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
        r#"sed -i 's/^verdict = .*/verdict = "comment"/' "$1""#,
    );
    let out = f
        .trd()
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
        .trd()
        .env("EDITOR", &editor)
        .args(["review", "edit", &id])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("No changes"));
    // Under --json the unchanged path is still exactly one document: the review.
    let json = f
        .trd()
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
        .trd()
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
    let out = f.trd().args(["review", "edit", &id]).output().unwrap();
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
        .trd()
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
fn post_sends_the_previewed_draft_and_refuses_when_it_changed() {
    let f = fixture();
    let id = f.drafted();
    // The daemon refuses a post whose expected draft differs from the stored one.
    let mut shown: trd_api::ReviewDraftDto =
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
        let _: trd_api::ProjectDto = self
            .rt
            .block_on(self.client.post(
                routes::PROJECTS,
                &trd_api::RegisterProjectReq { path: repo_str },
            ))
            .unwrap();
        repo
    }

    fn json_in(&self, dir: &Path, args: &[&str]) -> (i32, Value) {
        let out = self
            .trd()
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
    assert_eq!(size("acme/widget"), json!({ "path": GUIDE, "size": 28 }));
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
    assert_eq!(runs[0]["guide"], json!({ "path": GUIDE, "size": 28 }));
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

    let out = f.trd().args(["review", "guide"]).output().unwrap();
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
    assert_eq!(runs[0]["guide"], json!({ "path": GUIDE, "size": 28 }));
    // Not remembered without a terminal to ask on.
    let (_, doc) = f.json(&["review", "guide"]);
    assert!(doc["remembered"].is_null(), "{doc}");

    // Remembered: used without asking, and said so on stderr only.
    let (code, _) = f.json(&["review", "guide", "set", GUIDE]);
    assert_eq!(code, 0);
    let out = f
        .trd()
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
    let out = f.trd().args(["review", "list"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("GUIDE") && text.contains("pr-reviewer.md"),
        "{text}"
    );
}
