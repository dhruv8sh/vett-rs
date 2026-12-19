//! vett's first-party tab models (`crates/vett-packages/lua/*`) end to end: loaded by the
//! daemon over fakes seeded with pull requests, reviews, tasks, builds, milestones, issues,
//! a board and worktrees, refreshed, and every action and command dry-run.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value as Json, json};
use tower::ServiceExt;
use vett_core::forge::{CiConclusion, CiStatus, ItemKind, ItemState, MergeState};
use vett_core::issue_graph::{GraphIssue, IssueKey};
use vett_core::ports::{BuildStore, ReviewStore, Store, TaskStore};
use vett_core::project_view::{ContentKind, ProjectSnapshot, ViewLayout};
use vett_daemon::agent::FixedAgents;
use vett_daemon::config::Config;
use vett_daemon::scripting::Scripting;
use vett_daemon::state::{AppState, Ports};
use vett_model::Models;
use vett_paths::Paths;
use vett_protocol::{
    ActionOutcome, ActionRequest, ModelSnapshot, RequestId, Row, RowId, TabId, Value,
};
use vett_testkit::builders::{
    build_job, forge_item, milestone, pr, project_entry, repo_info, review_request, review_run,
    slug, task, ts, view, worktree,
};
use vett_testkit::fakes::{
    FakeBaseAdvisor, FakeDraftWriter, FakeForge, FakeInhibitor, FakeLoad, FakeRemoteRunner,
    FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

const REPO: &str = "o/demo";

/// Every tab the first-party packages declare (the `cargo` package's included).
const TABS: &[&str] = &[
    "boards",
    "builds",
    "cargo",
    "dashboard",
    "graph",
    "milestone_items",
    "milestones",
    "prs",
    "review_runs",
    "reviews",
    "settings",
    "tasks",
    "worktrees",
];

struct World {
    _home: tempfile::TempDir,
    _project: tempfile::TempDir,
    state: AppState,
    app: Router,
    /// The registered project's name and root.
    name: String,
    root: String,
    /// The task's worktree.
    wt: String,
    sc: Arc<Scripting>,
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Json>) -> (StatusCode, Json) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Json::String(String::from_utf8_lossy(&bytes).into()));
    (status, v)
}

fn seed_forge(forge: &FakeForge) {
    // Mine: #1 fails CI and conflicts; #2 is a stale draft. #3 is someone else's.
    let mut one = pr(REPO, 1, "octocat", ItemState::Open, "2026-11-25T00:00:00Z");
    one.title = "Fix login".into();
    one.labels = vec!["bug".into()];
    one.mergeable = MergeState::Conflicting;
    one.ci_status = Some(CiStatus {
        state: Some(CiConclusion::Failure),
        failed: Vec::new(),
        total: 3,
        pending: 0,
    });
    forge.set_merge_info(
        REPO,
        vett_core::forge::PrMergeInfo {
            number: 1,
            state: ItemState::Open,
            is_draft: false,
            head_ref: "branch-1".into(),
            head_sha: "head-1".into(),
            mergeable: MergeState::Conflicting,
            checks: Vec::new(),
            methods: vec![vett_core::forge::MergeMethod::Squash],
            base_ref: "main".into(),
            review_decision: None,
            closing_issues: Vec::new(),
            unresolved_threads: 0,
        },
    );
    forge.add_pr(one);
    let mut two = pr(REPO, 2, "octocat", ItemState::Open, "2026-10-01T00:00:00Z");
    two.is_draft = true;
    forge.add_pr(two);
    forge.add_pr(pr(
        REPO,
        3,
        "someone",
        ItemState::Open,
        "2026-11-25T00:00:00Z",
    ));

    // Review requests: #5 waits, #6 fails CI.
    forge.add_review_request(review_request(REPO, 5, "2026-11-25T00:00:00Z"));
    let mut six = review_request(REPO, 6, "2026-11-24T00:00:00Z");
    six.ci_status = Some(CiStatus {
        state: Some(CiConclusion::Failure),
        failed: Vec::new(),
        total: 1,
        pending: 0,
    });
    forge.add_review_request(six);

    // Milestones: v1.0 is overdue with open items, v2.0 has only closed ones.
    let mut v1 = milestone(REPO, 1, "v1.0");
    v1.due_on = Some(ts("2026-11-01T00:00:00Z"));
    v1.open_issues = 2;
    v1.closed_issues = 1;
    forge.add_milestone(v1);
    let mut v2 = milestone(REPO, 2, "v2.0");
    v2.closed_issues = 3;
    forge.add_milestone(v2);
    let mut item = forge_item(REPO, ItemKind::Issue, 10, "2026-11-20T00:00:00Z");
    item.milestone = Some("v1.0".into());
    item.labels = vec!["bug".into()];
    item.blocked_by = vec![11];
    forge.add_item(item);
    forge.set_issue_relations(REPO, 10, None, &[11]);

    // The issue graph: #21 waits for #20.
    let gi = |n: u64, blocked_by: &[u64]| GraphIssue {
        key: IssueKey::new(slug(REPO), n),
        title: format!("Issue {n}"),
        state: ItemState::Open,
        url: format!("https://github.com/{REPO}/issues/{n}"),
        author: "reporter".into(),
        assignees: vec!["octocat".into()],
        labels: Vec::new(),
        milestone: Some("v1.0".into()),
        board_status: None,
        parent: None,
        blocked_by: blocked_by
            .iter()
            .map(|b| IssueKey::new(slug(REPO), *b))
            .collect(),
        closing_prs: Vec::new(),
        stub: false,
    };
    forge.add_graph_issue(gi(20, &[]));
    forge.add_graph_issue(gi(21, &[20]));

    // A board with one table view holding issue #30.
    forge.link_board(REPO, 7, "Roadmap");
    forge.add_views(REPO, 7, vec![view(1, "Bugs", ViewLayout::Table, None)]);
    forge.set_snapshot(
        REPO,
        ProjectSnapshot {
            number: 7,
            title: "Roadmap".into(),
            fields: Vec::new(),
            entries: vec![project_entry(REPO, ContentKind::Issue, 30)],
        },
    );
}

#[allow(clippy::too_many_lines, reason = "one seed per tab")]
async fn world() -> World {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        builds: store.clone(),
        reviews: store.clone(),
        agent: Arc::new(FixedAgents {
            review: Arc::new(FakeReviewAgent::default()),
            advisor: Arc::new(FakeBaseAdvisor::default()),
            writer: Arc::new(FakeDraftWriter::default()),
        }),
        runner: Arc::new(FakeRunner::default()),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
        inhibitor: Arc::new(FakeInhibitor::default()),
        processes: Arc::new(vett_testkit::fakes::FakeProcesses::default()),
        notifier: Arc::new(vett_testkit::fakes::FakeNotifier::default()),
        state: store.clone(),
        costs: store.clone(),
        remotes: Arc::new(|_: &str, _: &vett_daemon::config::RemoteConfig| {
            Ok(Arc::new(FakeRemoteRunner::default())
                as Arc<dyn vett_core::ports::RemoteBuildRunner>)
        }),
        releases: Arc::new(vett_testkit::fakes::FakeReleases::default()),
    };
    // First-party packages load from the user's directory once synced there.
    vett_packages::sync(
        &Paths::from_home(home.path()).lua_dir(),
        "test",
        &vett_packages::SyncOptions::default(),
    )
    .unwrap();
    let state = AppState::new(ports, Paths::from_home(home.path()), Config::default()).unwrap();
    let app = vett_daemon::app(state.clone());

    let root = std::fs::canonicalize(project.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    vcs.add_repo(&root, repo_info(&root, Some(REPO)));
    let (s, b) = call(&app, "POST", "/v1/projects", Some(json!({ "path": root }))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let name = b["name"].as_str().unwrap().to_owned();
    let p = store.list_projects().await.unwrap().remove(0);

    seed_forge(&forge);

    // Tasks: an urgent one with a worktree, and a finished low one.
    let wt_dir = home.path().join("worktrees/fix-login");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let wt = std::fs::canonicalize(&wt_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let mut fix = task(100, &p, "fix-login");
    fix.priority = vett_core::task::TaskPriority::Urgent;
    fix.status = vett_core::task::TaskStatus::InProgress;
    fix.worktree = wt.clone().into();
    store.insert_task(&fix).await.unwrap();
    let mut docs = task(101, &p, "docs");
    docs.priority = vett_core::task::TaskPriority::Low;
    docs.status = vett_core::task::TaskStatus::Done;
    store.insert_task(&docs).await.unwrap();

    // Builds: a failed and a running one, both in the project.
    let mut failed = build_job(200, "cargo test", "2026-11-26T10:00:00Z");
    failed.cwd = root.clone().into();
    failed.project = Some(p.id);
    failed.state = vett_core::build::BuildState::Failed;
    failed.started_at = Some(ts("2026-11-26T10:00:00Z"));
    failed.finished_at = Some(ts("2026-11-26T10:01:30Z"));
    failed.exit_code = Some(101);
    store.insert_build(&failed).await.unwrap();
    let mut running = build_job(201, "cargo build", "2026-11-26T11:00:00Z");
    running.cwd = root.clone().into();
    running.project = Some(p.id);
    running.state = vett_core::build::BuildState::Running;
    running.started_at = Some(ts("2026-11-26T11:00:00Z"));
    store.insert_build(&running).await.unwrap();

    // Review runs: #5 drafted, #6 failed.
    let mut drafted = review_run(300, 5, "2026-11-26T09:00:00Z");
    drafted.project = p.id;
    drafted.repo = slug(REPO);
    drafted.state = vett_core::review::ReviewState::Drafted;
    drafted.draft = Some(vett_core::review::ReviewDraft {
        verdict: vett_core::review::Verdict::Approve,
        summary: "Looks good".into(),
        comments: Vec::new(),
    });
    store.insert_review(&drafted).await.unwrap();
    let mut broke = review_run(301, 6, "2026-11-26T08:00:00Z");
    broke.project = p.id;
    broke.repo = slug(REPO);
    broke.state = vett_core::review::ReviewState::Failed;
    broke.reason = Some("agent crashed".into());
    store.insert_review(&broke).await.unwrap();

    // Worktrees: the main checkout and the task's, which has local changes.
    vcs.set_worktrees(
        &root,
        vec![
            worktree(&root, Some("main")),
            worktree(&wt, Some("vett/fix-login")),
        ],
    );
    vcs.set_dirty(&wt);

    // The cargo package's tab needs a manifest: an empty source fails (see `empty_sources`).
    std::fs::write(project.path().join("Cargo.toml"), "[workspace]").unwrap();

    let sc = Scripting::start(&state).await;
    World {
        _home: home,
        _project: project,
        state,
        app,
        name,
        root,
        wt,
        sc,
    }
}

impl World {
    fn models(&self) -> Arc<Models> {
        self.sc.loaded().models.clone()
    }

    async fn snap(&self, tab: &str) -> ModelSnapshot {
        let models = self.models();
        let t = TabId(tab.into());
        models.refresh(&t).await.unwrap();
        let snap = models.snapshot(&t).unwrap();
        assert_eq!(snap.error, None, "tab `{tab}`");
        snap
    }
}

fn row<'a>(snap: &'a ModelSnapshot, id: &str) -> &'a Row {
    snap.rows
        .iter()
        .find(|r| r.id.0 == id)
        .unwrap_or_else(|| panic!("no row `{id}` in {}: {:#?}", snap.tab, ids(snap)))
}

fn ids(snap: &ModelSnapshot) -> Vec<&str> {
    snap.rows.iter().map(|r| r.id.0.as_str()).collect()
}

fn text<'a>(r: &'a Row, key: &str) -> &'a str {
    match r.cells.get(key) {
        Some(Value::String(s)) => s,
        other => panic!("cell `{key}` of `{}` is {other:?}", r.id),
    }
}

fn num(r: &Row, key: &str) -> f64 {
    match r.cells.get(key) {
        #[allow(clippy::cast_precision_loss, reason = "small test counts")]
        Some(Value::Int(n)) => *n as f64,
        Some(Value::Float(f)) => *f,
        other => panic!("cell `{key}` of `{}` is {other:?}", r.id),
    }
}

fn tag(r: &Row) -> Option<&str> {
    r.tag.as_ref().map(|t| t.label.as_str())
}

fn tag_count(snap: &ModelSnapshot, rule: &str) -> u64 {
    snap.rule_counts.get(rule).copied().unwrap_or(0)
}

#[tokio::test]
async fn every_tab_loads_and_refreshes_cleanly() {
    let w = world().await;
    let d = w.sc.diagnostics();
    assert!(d.is_empty(), "{d:#?}");
    let models = w.models();
    let cat: Vec<String> = models
        .catalogue()
        .tabs
        .into_iter()
        .map(|t| t.id.0)
        .collect();
    assert_eq!(
        cat.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        TABS.iter().copied().collect()
    );
    for t in &cat {
        let snap = w.snap(t).await;
        assert!(!snap.rows.is_empty(), "tab `{t}` shows no rows");
    }
}

#[tokio::test]
async fn prs_show_mine_with_ci_conflicts_and_staleness() {
    let w = world().await;
    let s = w.snap("prs").await;
    assert_eq!(
        ids(&s),
        ["o/demo#1", "o/demo#2"],
        "someone else's #3 is not mine"
    );
    let one = row(&s, "o/demo#1");
    assert_eq!(text(one, "project"), w.name);
    assert_eq!(text(one, "title"), "Fix login");
    assert_eq!(text(one, "checks"), "conflict ✘ CI");
    assert_eq!(text(one, "stage"), "ready");
    assert_eq!(
        one.cells["labels"],
        Value::List(vec![Value::String("bug".into())])
    );
    assert!(matches!(one.cells["updated"], Value::Timestamp(_)));
    assert_eq!(tag(one), Some("CI failing"));
    let two = row(&s, "o/demo#2");
    assert_eq!(text(two, "stage"), "draft");
    assert_eq!(text(two, "checks"), "–");
    assert_eq!(tag(two), Some("Stale"));
    assert_eq!(
        (tag_count(&s, "ci_failing"), tag_count(&s, "stale")),
        (1, 1)
    );
    let cols: Vec<&str> = s.columns.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        cols,
        [
            "repo", "#", "title", "", "status", "checks", "reviews", "branch", "updated"
        ]
    );
}

#[tokio::test]
async fn reviews_show_requests_and_runs() {
    let w = world().await;
    let s = w.snap("reviews").await;
    assert_eq!(s.total, 2);
    let five = row(&s, "o/demo#5");
    assert_eq!(text(five, "review"), "0000012c drafted");
    assert_eq!(text(five, "project"), w.name);
    assert_eq!(tag(five), Some("Draft to post"));
    assert_eq!(tag(row(&s, "o/demo#6")), Some("CI failing"));

    let s = w.snap("review_runs").await;
    let drafted = row(&s, &uuid(300));
    assert_eq!(text(drafted, "state"), "drafted");
    assert_eq!(text(drafted, "verdict"), "approve");
    assert_eq!(text(drafted, "pr"), "o/demo#5");
    assert_eq!(tag(drafted), Some("Ready to post"));
    let failed = row(&s, &uuid(301));
    assert_eq!(text(failed, "note"), "agent crashed");
    assert_eq!(tag(failed), Some("Failed"));
    assert_eq!((tag_count(&s, "drafted"), tag_count(&s, "failed")), (1, 1));
}

#[tokio::test]
async fn builds_show_state_where_and_duration() {
    let w = world().await;
    let s = w.snap("builds").await;
    let failed = row(&s, &uuid(200));
    assert_eq!(text(failed, "state"), "failed");
    assert_eq!(text(failed, "project"), w.name);
    assert_eq!(text(failed, "where"), "local");
    assert_eq!(failed.cells["took"], Value::DurationMs(90_000));
    assert_eq!(num(failed, "exit_code"), 101.0);
    assert_eq!(tag(failed), Some("Failed"));
    let running = row(&s, &uuid(201));
    assert_eq!(running.cells["active"], Value::Bool(true));
    assert_eq!(tag(running), Some("Running"));
}

#[tokio::test]
async fn tasks_are_ordered_by_priority_and_tagged() {
    let w = world().await;
    let s = w.snap("tasks").await;
    assert_eq!(ids(&s), [uuid(100), uuid(101)], "urgent first");
    let fix = row(&s, &uuid(100));
    assert_eq!(text(fix, "slug"), "fix-login");
    assert_eq!(text(fix, "status"), "in_progress");
    assert_eq!(text(fix, "worktree"), w.wt);
    assert_eq!(tag(fix), Some("Urgent"));
    assert_eq!(tag(row(&s, &uuid(101))), None, "done tasks are not flagged");
}

#[tokio::test]
async fn milestones_and_their_items() {
    let w = world().await;
    let s = w.snap("milestones").await;
    let v1 = row(&s, "o/demo/1");
    assert_eq!(text(v1, "title"), "v1.0");
    assert_eq!((num(v1, "open"), num(v1, "progress")), (2.0, 33.0));
    assert_eq!(tag(v1), Some("Overdue"));
    assert_eq!(tag(row(&s, "o/demo/2")), Some("Ready to close"));

    let s = w.snap("milestone_items").await;
    let it = row(&s, "o/demo#10");
    assert_eq!(text(it, "milestone"), "v1.0");
    assert_eq!(text(it, "kind"), "issue");
    assert_eq!(
        it.cells["blocked_by"],
        Value::List(vec![Value::String("#11".into())])
    );
    assert_eq!(tag(it), Some("Blocked"));
}

#[tokio::test]
async fn worktrees_graph_boards_dashboard_and_settings() {
    let w = world().await;
    let s = w.snap("worktrees").await;
    let main = row(&s, &w.root);
    assert_eq!(text(main, "kind"), "main");
    assert_eq!(tag(main), None);
    let wt = row(&s, &w.wt);
    assert_eq!(text(wt, "task"), "fix-login");
    assert_eq!(text(wt, "status"), "● dirty · in_progress");
    assert_eq!(wt.cells["idle"], Value::Bool(true));
    assert_eq!(tag(wt), Some("Dirty"));

    let s = w.snap("graph").await;
    let blocked = row(&s, "o/demo#21");
    assert_eq!(text(blocked, "status"), "blocked");
    assert_eq!(
        blocked.cells["blocked_by"],
        Value::List(vec![Value::String("#20".into())])
    );
    assert_eq!(text(row(&s, "o/demo#20"), "status"), "ready");
    assert_eq!(
        tag_count(&s, "critical"),
        2,
        "#20 → #21 is v1.0's critical path"
    );

    let s = w.snap("boards").await;
    let item = row(&s, "o/demo/7/1/o/demo#30");
    assert_eq!(
        (text(item, "board"), text(item, "view")),
        ("Roadmap", "Bugs")
    );
    assert_eq!(text(item, "project"), w.name);

    let s = w.snap("dashboard").await;
    let p = &s.rows[0];
    assert_eq!(text(p, "project"), w.name);
    assert_eq!(
        (num(p, "tasks"), num(p, "builds"), num(p, "drafts")),
        (1.0, 1.0, 1.0),
        "active tasks, active builds, drafted reviews"
    );
    assert_eq!(tag(p), Some("Drafts to post"));
    assert_eq!(text(p, "health"), "busy");
    // The summary: totals over the projects, the queue, recent events.
    let x = &s.extras;
    assert_eq!(x["totals"]["projects"], 1, "{x:#}");
    assert_eq!(x["totals"]["builds"], 1, "{x:#}");
    assert_eq!(x["builds"].as_array().map(Vec::len), Some(1), "{x:#}");
    assert_eq!(x["reviews"].as_array().map(Vec::len), Some(1), "{x:#}");
    assert!(
        x["events"].as_array().is_some_and(|e| !e.is_empty()),
        "{x:#}"
    );
    assert_eq!(s.error, None);

    let s = w.snap("settings").await;
    let editor = row(&s, "global:apps.editor");
    assert_eq!(text(editor, "source"), "system");
    assert!(
        !editor.cells.contains_key("project"),
        "global rows pass any focus"
    );
    assert_eq!(
        text(row(&s, &format!("{}:apps.editor", w.name)), "project"),
        w.name
    );
}

fn uuid(n: u128) -> String {
    format!("00000000-0000-0000-0000-{n:012x}")
}

/// One action to dry-run: its tab, name, rows, args, and the mutating primitives it calls.
struct Case {
    tab: &'static str,
    action: &'static str,
    rows: Vec<String>,
    args: Json,
    calls: &'static [&'static str],
}

fn case(
    tab: &'static str,
    action: &'static str,
    rows: &[&str],
    args: Json,
    calls: &'static [&'static str],
) -> Case {
    Case {
        tab,
        action,
        rows: rows.iter().map(|r| (*r).to_owned()).collect(),
        args,
        calls,
    }
}

#[allow(clippy::too_many_lines, reason = "one case per action, a table")]
fn cases(w: &World) -> Vec<Case> {
    let (pr1, pr2) = ("o/demo#1", "o/demo#2");
    let (drafted, failed_run) = (uuid(300), uuid(301));
    let (failed_build, running_build) = (uuid(200), uuid(201));
    let fix = uuid(100);
    let project = uuid(1);
    let board_item = "o/demo/7/1/o/demo#30";
    let mut v = vec![
        case("prs", "review", &[pr1], json!({}), &["review.start"]),
        case("prs", "merge", &[pr1], json!({}), &["pr.merge"]),
        case("prs", "draft", &[pr2], json!({}), &["pr.set_draft"]),
        case(
            "prs",
            "milestone",
            &[pr1, pr2],
            json!({"milestone": "v1.0"}),
            &["forge.set_milestone", "forge.set_milestone"],
        ),
        case(
            "prs",
            "labels",
            &[pr1],
            json!({"add": ["bug"]}),
            &["forge.edit_labels"],
        ),
        case("prs", "task", &[pr1], json!({}), &["task.create"]),
        // Form-shaped arguments: text for lists, `+a -b` label edits, "" for absent.
        case(
            "prs",
            "labels",
            &[pr1],
            json!({"edit": "+bug -wip"}),
            &["forge.edit_labels"],
        ),
        case(
            "prs",
            "review",
            &[pr1],
            json!({"effort": "high", "model": "", "agents": "2", "force_over_cap": false}),
            &["review.start"],
        ),
        case(
            "prs",
            "issue",
            &[pr1],
            json!({"title": "Flaky", "body": "", "labels": "bug p1"}),
            &["issue.create"],
        ),
        case(
            "builds",
            "fetch",
            &[&failed_build],
            json!({"destination": w.root, "paths": "target/app target/lib"}),
            &["build.fetch"],
        ),
        case(
            "builds",
            "cancel",
            &[&running_build],
            json!({"reason": ""}),
            &["build.cancel"],
        ),
        case(
            "dashboard",
            "task",
            &[&project],
            json!({"name": "x", "base": "", "issue": "#4", "priority": "high"}),
            &["task.create"],
        ),
        case(
            "prs",
            "issue",
            &[pr1],
            json!({"title": "Flaky login"}),
            &["issue.create"],
        ),
        case(
            "reviews",
            "start",
            &["o/demo#5"],
            json!({"effort": "high"}),
            &["review.start"],
        ),
        case(
            "reviews",
            "milestone",
            &["o/demo#5"],
            json!({"milestone": "v1.0"}),
            &["forge.set_milestone"],
        ),
        case(
            "reviews",
            "labels",
            &["o/demo#5"],
            json!({"remove": ["wip"]}),
            &["forge.edit_labels"],
        ),
        case(
            "review_runs",
            "edit_draft",
            &[&drafted],
            json!({"verdict": "request_changes", "summary": "needs work", "include": []}),
            &["review.edit_draft"],
        ),
        case(
            "reviews",
            "start",
            &["o/demo#5"],
            json!({"effort": "", "agents": "2", "force_over_cap": false}),
            &["review.start"],
        ),
        case(
            "review_runs",
            "post",
            &[&drafted],
            json!({}),
            &["review.post"],
        ),
        case(
            "review_runs",
            "cancel",
            &[&failed_run],
            json!({}),
            &["review.cancel"],
        ),
        case(
            "review_runs",
            "delete",
            &[&failed_run],
            json!({}),
            &["review.delete"],
        ),
        case(
            "review_runs",
            "retry",
            &[&failed_run],
            json!({}),
            &["review.start"],
        ),
        case(
            "builds",
            "cancel",
            &[&running_build],
            json!({}),
            &["build.cancel"],
        ),
        case(
            "builds",
            "rerun",
            &[&failed_build],
            json!({}),
            &["build.submit"],
        ),
        case(
            "builds",
            "fetch",
            &[&failed_build],
            json!({"destination": w.root, "paths": ["target/app"]}),
            &["build.fetch"],
        ),
        case("tasks", "raise", &[&fix], json!({}), &["task.set_priority"]),
        case("tasks", "lower", &[&fix], json!({}), &["task.set_priority"]),
        case(
            "tasks",
            "status",
            &[&fix],
            json!({"status": "blocked"}),
            &["task.set_status"],
        ),
        case("tasks", "delete", &[&fix], json!({}), &["task.delete"]),
        case(
            "tasks",
            "create",
            &[],
            json!({"name": "new thing", "project": w.name, "base": "", "issue": "#7"}),
            &["task.create"],
        ),
        case("tasks", "abandon", &[&fix], json!({}), &["task.abandon"]),
        case(
            "tasks",
            "open_pr",
            &[&fix],
            json!({}),
            &["pr.draft", "pr.create"],
        ),
        case(
            "tasks",
            "launch",
            &[&fix],
            json!({"terminal": "kitty"}),
            &["task.record_launch"],
        ),
        case(
            "milestones",
            "new",
            &[],
            json!({"repo": REPO, "title": "v3.0", "due_on": "2027-01-31", "description": ""}),
            &["milestone.create"],
        ),
        case(
            "milestones",
            "edit",
            &["o/demo/1"],
            json!({"title": "v1.1"}),
            &["milestone.edit"],
        ),
        case(
            "milestones",
            "roll",
            &["o/demo/1"],
            json!({"to": "v2.0"}),
            &["milestone.roll"],
        ),
        case(
            "milestones",
            "close",
            &["o/demo/2"],
            json!({}),
            &["milestone.close"],
        ),
        case(
            "milestones",
            "reopen",
            &["o/demo/2"],
            json!({}),
            &["milestone.reopen"],
        ),
        case(
            "milestones",
            "issue",
            &["o/demo/1"],
            json!({"description": "login breaks"}),
            &["issue.draft", "issue.create"],
        ),
        case(
            "milestone_items",
            "milestone",
            &["o/demo#10"],
            json!({"milestone": "v2.0"}),
            &["forge.set_milestone"],
        ),
        case(
            "milestone_items",
            "labels",
            &["o/demo#10"],
            json!({"add": ["p1"]}),
            &["forge.edit_labels"],
        ),
        case(
            "milestone_items",
            "parent",
            &["o/demo#10"],
            json!({"parent": 20}),
            &["issue.set_parent"],
        ),
        case(
            "milestone_items",
            "blocker",
            &["o/demo#10"],
            json!({"by": "#11", "blocked": false}),
            &["issue.set_blocked_by"],
        ),
        case(
            "milestone_items",
            "task",
            &["o/demo#10"],
            json!({}),
            &["task.create"],
        ),
        case(
            "worktrees",
            "remove",
            &[&w.wt],
            json!({}),
            &["worktree.prune"],
        ),
        case("worktrees", "prune", &[], json!({}), &["worktree.prune"]),
        case(
            "worktrees",
            "prune_suggested",
            &[],
            json!({}),
            &["worktree.prune"],
        ),
        case(
            "settings",
            "set",
            &["global:milestones.semver"],
            json!({"value": true}),
            &["setting.set"],
        ),
        case(
            "settings",
            "reset",
            &["global:milestones.semver"],
            json!({}),
            &["setting.unset"],
        ),
        case(
            "graph",
            "block",
            &["o/demo#20"],
            json!({"by": 21}),
            &["issue.set_blocked_by"],
        ),
        case(
            "graph",
            "unblock",
            &["o/demo#21"],
            json!({"by": 20}),
            &["issue.set_blocked_by"],
        ),
        case(
            "graph",
            "milestone",
            &["o/demo#21"],
            json!({"milestone": "v2.0"}),
            &["forge.set_milestone"],
        ),
        case(
            "graph",
            "labels",
            &["o/demo#21"],
            json!({"add": ["blocked"]}),
            &["forge.edit_labels"],
        ),
        case("graph", "task", &["o/demo#20"], json!({}), &["task.create"]),
        case(
            "graph",
            "export",
            &["o/demo#20"],
            json!({"path": "issues.mmd", "format": "mmd", "milestone": ""}),
            &["fs.write"],
        ),
        case(
            "graph",
            "labels",
            &["o/demo#20"],
            json!({"edit": "+bug -wip"}),
            &["forge.edit_labels"],
        ),
        case(
            "boards",
            "status",
            &[board_item],
            json!({"status": "Done"}),
            &["forge.set_status"],
        ),
        case(
            "boards",
            "milestone",
            &[board_item],
            json!({"milestone": "v1.0"}),
            &["forge.set_milestone"],
        ),
        case(
            "boards",
            "labels",
            &[board_item],
            json!({"add": ["bug"]}),
            &["forge.edit_labels"],
        ),
        case("boards", "task", &[board_item], json!({}), &["task.create"]),
        case(
            "dashboard",
            "task",
            &[&project],
            json!({"name": "new thing"}),
            &["task.create"],
        ),
        case(
            "dashboard",
            "remove",
            &[&project],
            json!({}),
            &["project.remove"],
        ),
        case(
            "dashboard",
            "add",
            &[],
            json!({"path": "/somewhere/else"}),
            &["project.register"],
        ),
        case(
            "dashboard",
            "sync",
            &[&project],
            json!({}),
            &["task.sync_prs"],
        ),
    ];
    v.sort_by_key(|c| (c.tab, c.action));
    v
}

/// The names of every tab's actions, from the loaded manifests.
fn declared_actions(w: &World) -> BTreeSet<(String, String)> {
    let host = w.sc.loaded().host.clone();
    let mut out = BTreeSet::new();
    for t in TABS {
        let spec = host.export_json(vett_lua::ExportKind::Tab, t).unwrap();
        if let Some(actions) = spec["actions"].as_object() {
            for name in actions.keys() {
                out.insert(((*t).to_owned(), name.clone()));
            }
        }
    }
    out
}

#[tokio::test]
async fn every_action_dry_runs_to_its_primitives() {
    let w = world().await;
    let models = w.models();
    for t in TABS {
        w.snap(t).await;
    }
    let cases = cases(&w);
    let covered: BTreeSet<(String, String)> = cases
        .iter()
        .map(|c| (c.tab.to_owned(), c.action.to_owned()))
        .collect();
    assert_eq!(
        covered,
        declared_actions(&w),
        "every declared action has a case"
    );
    let reg = vett_daemon::prims::registry().unwrap();
    for (i, c) in cases.iter().enumerate() {
        let what = format!("{}.{}", c.tab, c.action);
        let resp = models
            .action(ActionRequest {
                id: RequestId(u64::try_from(i).unwrap()),
                tab: TabId(c.tab.into()),
                action: c.action.into(),
                rows: c.rows.iter().map(|r| RowId(r.clone())).collect(),
                args: c.args.clone(),
                dry_run: true,
            })
            .await;
        let ActionOutcome::Preview { preview } = resp.outcome else {
            panic!("{what}: {:?}", resp.outcome)
        };
        let effects = preview["effects"].as_array().unwrap();
        let mutating: Vec<&Json> = effects.iter().filter(|e| e["effect"] != "read").collect();
        let called: Vec<&str> = mutating
            .iter()
            .map(|e| e["primitive"].as_str().unwrap())
            .collect();
        assert_eq!(called, c.calls, "{what}: {preview:#}");
        for e in mutating {
            let p = e["primitive"].as_str().unwrap();
            assert_eq!(
                e["effect"].as_str().unwrap(),
                reg.get(p).unwrap().effect().to_string(),
                "{what}: {p}"
            );
            assert!(!e["preview"].is_null(), "{what}: {p} previews nothing");
        }
    }
}

#[tokio::test]
async fn destructive_and_costly_actions_ask_first() {
    let w = world().await;
    let models = w.models();
    for t in ["prs", "reviews", "tasks"] {
        w.snap(t).await;
    }
    let ask = |tab: &str, action: &str, row: &str, args: Json| ActionRequest {
        id: RequestId(1),
        tab: TabId(tab.into()),
        action: action.into(),
        rows: vec![RowId(row.into())],
        args,
        dry_run: false,
    };
    // Destructive: its dry run says so.
    let r = models
        .action(ask("prs", "merge", "o/demo#1", json!({})))
        .await;
    let ActionOutcome::NeedsConfirmation { preview, .. } = r.outcome else {
        panic!("{:?}", r.outcome)
    };
    assert_eq!(preview["effects"][0]["primitive"], "pr.merge");
    assert_eq!(preview["effects"][0]["effect"], "destructive");
    let r = models
        .action(ask("tasks", "delete", &uuid(100), json!({})))
        .await;
    assert!(
        matches!(r.outcome, ActionOutcome::NeedsConfirmation { .. }),
        "{:?}",
        r.outcome
    );
    // Spends tokens: always asks.
    let r = models
        .action(ask("reviews", "start", "o/demo#5", json!({})))
        .await;
    let ActionOutcome::NeedsConfirmation { preview, .. } = r.outcome else {
        panic!("{:?}", r.outcome)
    };
    assert_eq!(preview["effects"][0]["effect"], "external");
    // A plain write runs at once.
    let r = models
        .action(ask("prs", "draft", "o/demo#2", json!({})))
        .await;
    assert!(
        matches!(r.outcome, ActionOutcome::Done { .. }),
        "{:?}",
        r.outcome
    );
}

#[tokio::test]
async fn every_command_dry_runs() {
    let w = world().await;
    let cases: Vec<(&str, Json, &[&str])> = vec![
        (
            "draft_issue",
            json!({"project": w.name, "description": "login breaks"}),
            &["issue.draft", "issue.create"],
        ),
        ("export_graph", json!({"path": "issues.md"}), &["fs.write"]),
        (
            "forget_review_guide",
            json!({"project": w.name}),
            &["review.forget_guide"],
        ),
        (
            "new_issue",
            json!({"project": w.name, "title": "Flaky login"}),
            &["issue.create"],
        ),
        (
            "new_milestone",
            json!({"repo": REPO, "bump": "minor"}),
            &["milestone.create"],
        ),
        (
            "new_task",
            json!({"name": "fix signup", "project": w.name}),
            &["task.create"],
        ),
        (
            "register_project",
            json!({"path": w.root}),
            &["project.register"],
        ),
        (
            "remove_project",
            json!({"project": w.name}),
            &["project.remove"],
        ),
        (
            "set_review_guide",
            json!({"project": w.name, "never": true}),
            &["review.set_guide"],
        ),
        (
            "start_reviews",
            json!({"prs": [{"project": w.name, "number": 5}]}),
            &["review.start"],
        ),
        (
            "submit_build",
            json!({"command": "cargo test", "cwd": w.root}),
            &["build.submit"],
        ),
        (
            "suggest_base",
            json!({"project": w.name}),
            &["task.suggest_base"],
        ),
        ("sync_tasks", json!({}), &["task.sync_prs"]),
    ];
    let declared: BTreeSet<String> =
        w.sc.loaded()
            .host
            .packages()
            .into_iter()
            .filter(|p| vett_packages::names().contains(&p.name))
            .flat_map(|p| p.commands)
            .collect();
    assert_eq!(
        cases
            .iter()
            .map(|c| c.0.to_owned())
            .collect::<BTreeSet<_>>(),
        declared,
        "every first-party command has a case"
    );
    for (name, args, calls) in cases {
        let (s, b) = call(
            &w.app,
            "POST",
            "/v1/scripts/run",
            Some(json!({"command": name, "args": args, "dry_run": true})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{name}: {b}");
        assert_eq!(b["outcome"], "preview", "{name}: {b}");
        let called: Vec<&str> = b["effects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["primitive"].as_str().unwrap())
            .collect();
        assert_eq!(called, calls, "{name}: {b:#}");
    }
    let _ = &w.state;
}

/// Every `vett.<ns>.<name>(` the first-party packages write is a registered primitive with
/// a stub: a typo fails here, not only when that line runs.
#[test]
fn packages_call_only_registered_primitives() {
    // `view.*` are the frontends' view primitives (vett-view checks those).
    const HOST: &[&str] = &["package", "fn", "hook", "log", "err", "dry_run", "view"];
    let reg = vett_daemon::prims::registry().unwrap();
    let stubs = vett_engine::stubs::luau_declarations(&reg);
    let lua = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vett-packages/lua");
    let mut called = BTreeSet::new();
    let mut stack = vec![lua];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for chunk in src.split("vett.").skip(1) {
                let name: String = chunk
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
                    .collect();
                let rest = &chunk[name.len()..];
                let mut parts = name.split('.');
                let ns = parts.next().unwrap_or_default();
                if HOST.contains(&ns) || !(rest.starts_with('(') || rest.starts_with(',')) {
                    continue;
                }
                called.insert((name.clone(), path.display().to_string()));
            }
        }
    }
    assert!(called.len() > 40, "{called:?}");
    let bad: Vec<_> = called
        .iter()
        .filter(|(name, _)| {
            let leaf = name.rsplit('.').next().unwrap();
            reg.get(name).is_none() || !stubs.contains(&format!("{leaf}: ("))
        })
        .collect();
    assert!(bad.is_empty(), "not registered primitives: {bad:#?}");
}
