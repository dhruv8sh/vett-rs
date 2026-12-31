use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::ItemState;
use vett_daemon::agent::{AgentLocator, FixedAgents};
use vett_daemon::config::Config;
use vett_daemon::state::{AppState, Ports};
use vett_paths::Paths;
use vett_testkit::builders::{pr, repo_info, worktree};
use vett_testkit::fakes::{
    FakeBaseAdvisor, FakeDraftWriter, FakeForge, FakeInhibitor, FakeLoad, FakeRemoteRunner,
    FakeReviewAgent, FakeRunner, FakeVcs, FixedClock, MemStore, SeqIds,
};

pub struct Harness {
    _home: tempfile::TempDir,
    pub state: AppState,
    pub app: Router,
    pub forge: Arc<FakeForge>,
    pub vcs: Arc<FakeVcs>,
    pub store: Arc<MemStore>,
    pub runner: Arc<FakeRunner>,
    pub agent: Arc<FakeReviewAgent>,
    pub advisor: Arc<FakeBaseAdvisor>,
    pub writer: Arc<FakeDraftWriter>,
    pub inhibitor: Arc<FakeInhibitor>,
    pub notifier: Arc<vett_testkit::fakes::FakeNotifier>,
    pub processes: Arc<vett_testkit::fakes::FakeProcesses>,
    pub clock: Arc<FixedClock>,
    pub releases: Arc<vett_testkit::fakes::FakeReleases>,
    /// The fake runner of each configured remote, by name.
    pub remotes: Remotes,
    pub steps: Arc<vett_testkit::fakes::FakeSteps>,
}

type Remotes = Arc<std::sync::Mutex<std::collections::HashMap<String, Arc<FakeRemoteRunner>>>>;

impl Harness {
    fn remote(&self, name: &str) -> Arc<FakeRemoteRunner> {
        self.remotes.lock().unwrap()[name].clone()
    }
}

pub fn harness() -> Harness {
    let mut config = Config::default();
    config.builds.max_concurrent = Some(1);
    harness_with(config)
}

pub fn harness_with(config: Config) -> Harness {
    harness_with_agent(config, None)
}

/// `locator` replaces the fake agent (which is then never started).
pub fn harness_with_agent(config: Config, locator: Option<Arc<dyn AgentLocator>>) -> Harness {
    let home = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeReviewAgent::default());
    let advisor = Arc::new(FakeBaseAdvisor::default());
    let writer = Arc::new(FakeDraftWriter::default());
    let locator = locator.unwrap_or_else(|| {
        Arc::new(FixedAgents {
            review: agent.clone(),
            advisor: advisor.clone(),
            writer: writer.clone(),
        })
    });
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    let runner = Arc::new(FakeRunner::default());
    let inhibitor = Arc::new(FakeInhibitor::default());
    let notifier = Arc::new(vett_testkit::fakes::FakeNotifier::default());
    let clock = Arc::new(FixedClock::default());
    let remotes = Remotes::default();
    let processes = Arc::new(vett_testkit::fakes::FakeProcesses::default());
    let releases = Arc::new(vett_testkit::fakes::FakeReleases::default());
    let steps = Arc::new(vett_testkit::fakes::FakeSteps::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        workflows: store.clone(),
        steps: Some(steps.clone()),
        builds: store.clone(),
        reviews: store.clone(),
        agent: locator,
        runner: runner.clone(),
        load: Arc::new(FakeLoad::idle()),
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: clock.clone(),
        ids: Arc::new(SeqIds::default()),
        inhibitor: inhibitor.clone(),
        processes: processes.clone(),
        notifier: notifier.clone(),
        state: store.clone(),
        costs: store.clone(),
        remotes: {
            let remotes = remotes.clone();
            Arc::new(move |name: &str, _: &vett_daemon::config::RemoteConfig| {
                let runner = Arc::new(FakeRemoteRunner::default());
                remotes
                    .lock()
                    .unwrap()
                    .insert(name.to_string(), runner.clone());
                Ok(runner as Arc<dyn vett_core::ports::RemoteBuildRunner>)
            })
        },
        releases: releases.clone(),
    };
    let state = AppState::new(ports, Paths::from_home(home.path()), config).unwrap();
    let app = vett_daemon::app(state.clone());
    Harness {
        _home: home,
        state,
        app,
        forge,
        vcs,
        store,
        runner,
        agent,
        advisor,
        writer,
        inhibitor,
        notifier,
        processes,
        clock,
        releases,
        remotes,
        steps,
    }
}

pub async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
    (status, value)
}

impl Harness {
    async fn register(&self, root: &str, repo: &str) -> Value {
        self.vcs.add_repo(root, repo_info(root, Some(repo)));
        let (status, body) = call(
            &self.app,
            "POST",
            "/v1/projects",
            Some(json!({ "path": root })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
}

#[tokio::test]
async fn keep_awake_follows_the_setting_and_shows_in_status() {
    let h = harness();
    // `while_busy` and idle: nothing held.
    h.state.tick_keep_awake().await;
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(
        status["keep_awake"],
        json!({ "mode": "while_busy", "active": false, "reason": null })
    );
    assert!(!h.inhibitor.held());

    let (code, set) = call(
        &h.app,
        "PUT",
        "/v1/settings/power.keep_awake",
        Some(json!({ "value": "always" })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{set}");
    h.state.tick_keep_awake().await;
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status["keep_awake"]["mode"], "always");
    assert_eq!(status["keep_awake"]["active"], true);
    assert!(h.inhibitor.held());
    let events = h.state.events.since(0, 100).await.unwrap();
    let awake: Vec<_> = events
        .iter()
        .filter(|e| e.kind.as_str() == "power.keep_awake")
        .collect();
    assert_eq!(awake.len(), 1, "{events:?}");
    assert_eq!(awake[0].payload["active"], true);

    let (code, _) = call(
        &h.app,
        "PUT",
        "/v1/settings/power.keep_awake",
        Some(json!({ "value": "off" })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    h.state.tick_keep_awake().await;
    assert!(!h.inhibitor.held());
    assert_eq!(h.inhibitor.log().len(), 2, "{:?}", h.inhibitor.log());
    let (code, bad) = call(
        &h.app,
        "PUT",
        "/v1/settings/power.keep_awake",
        Some(json!({ "value": "sometimes" })),
    )
    .await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
}

#[tokio::test]
async fn an_agent_helper_call_keeps_the_machine_awake_while_it_runs() {
    let h = harness();
    let token = h.state.keep_awake.helper_call();
    h.state.tick_keep_awake().await;
    assert!(h.inhibitor.held());
    assert_eq!(h.inhibitor.log(), ["acquire 1 agent call running"]);
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status["keep_awake"]["reason"], "1 agent call running");
    drop(token);
    // Released only after the debounce (the fake clock does not move here).
    h.state.tick_keep_awake().await;
    assert!(h.inhibitor.held());
}

#[tokio::test]
async fn health_and_status() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["version"], vett_api::VERSION);

    h.register("/src/widget", "acme/widget").await;
    let (_, status_body) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_body["projects"], 1);
    assert!(
        status_body["socket"]
            .as_str()
            .unwrap()
            .ends_with("run/vett.sock")
    );
}

#[tokio::test]
async fn register_list_and_remove_projects() {
    let h = harness();
    let created = h.register("/src/widget", "acme/widget").await;
    assert_eq!(created["name"], "widget");
    assert_eq!(created["repo"], "acme/widget");

    let (_, list) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (status, removed) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed["name"], "widget");

    let (status, err) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "not_found");
}

#[tokio::test]
async fn relative_paths_are_rejected() {
    let h = harness();
    let (status, err) = call(
        &h.app,
        "POST",
        "/v1/projects",
        Some(json!({ "path": "src/widget" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(err["error"]["code"], "invalid");
}

#[tokio::test]
async fn prs_partial_failure_returns_warning() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.register("/src/gadget", "acme/gadget").await;
    h.forge.add_pr(pr(
        "acme/widget",
        7,
        "octocat",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    ));
    h.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated")
            .with_hint("run `gh auth login`"),
    );

    let (status, body) = call(&h.app, "GET", "/v1/forge/prs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["items"][0]["number"], 7);
    assert_eq!(body["items"][0]["state"], "open");
    assert_eq!(body["warnings"][0]["repo"], "acme/gadget");
    assert_eq!(body["warnings"][0]["code"], "auth");
    assert_eq!(body["warnings"][0]["hint"], "run `gh auth login`");
}

#[tokio::test]
async fn listed_prs_issues_and_review_requests_carry_the_configured_board_status() {
    let mut config = Config::default();
    config.projects.insert(
        "acme/widget".into(),
        vett_daemon::config::RepoConfig {
            board: Some(vett_core::forge::BoardRef::Number(7)),
            ..Default::default()
        },
    );
    let h = harness_with(config);
    h.register("/src/widget", "acme/widget").await;
    h.forge.add_pr(pr(
        "acme/widget",
        7,
        "octocat",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    ));
    h.forge.add_issue(vett_testkit::builders::issue(
        "acme/widget",
        8,
        &[],
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    ));
    h.forge
        .add_review_request(vett_testkit::builders::review_request(
            "acme/widget",
            9,
            "2026-11-20T00:00:00Z",
        ));
    for n in [7, 8, 9] {
        h.forge
            .add_project_item("acme/widget", n, (1, "Triage"), Some(("New", "GRAY")));
        h.forge
            .add_project_item("acme/widget", n, (7, "Sprint"), Some(("In Review", "BLUE")));
    }
    let want = json!({"project": "Sprint", "name": "In Review", "color": "BLUE"});
    for uri in ["/v1/forge/prs", "/v1/forge/issues", "/v1/reviews/requests"] {
        let (status, body) = call(&h.app, "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body["items"][0]["board_status"], want, "{uri}: {body}");
        assert_eq!(body["warnings"], json!([]), "{uri}");
    }
}

#[tokio::test]
async fn a_failed_board_fetch_is_a_board_warning_not_an_error() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.forge.add_pr(pr(
        "acme/widget",
        7,
        "octocat",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    ));
    h.forge.fail_project_items(PortError::new(
        PortErrorKind::Internal,
        "gh failed: INSUFFICIENT_SCOPES",
    ));
    let (status, body) = call(&h.app, "GET", "/v1/forge/prs", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"][0]["state"], "open");
    assert_eq!(body["items"][0]["board_status"], Value::Null);
    assert_eq!(body["warnings"][0]["board"], true);
    assert_eq!(
        body["warnings"][0]["message"],
        "board status unavailable: gh failed: INSUFFICIENT_SCOPES"
    );
}

#[tokio::test]
async fn all_repos_failing_maps_to_error_status() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::Missing, "`gh` is not installed"),
    );
    let (status, body) = call(&h.app, "GET", "/v1/forge/issues", None).await;
    assert_eq!(status.as_u16(), 424);
    assert_eq!(body["error"]["code"], "dependency_missing");
}

#[tokio::test]
async fn current_scope_requires_cwd_and_auto_registers() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/forge/prs?scope=current", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "usage");

    h.vcs
        .add_repo("/src/widget", repo_info("/src/widget", Some("acme/widget")));
    h.forge.add_pr(pr(
        "acme/widget",
        1,
        "a",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    ));
    let (status, body) = call(
        &h.app,
        "GET",
        "/v1/forge/prs?scope=current&cwd=%2Fsrc%2Fwidget%2Fsub",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1);
    let (_, projects) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(projects[0]["name"], "widget");
}

#[tokio::test]
async fn current_scope_outside_repo_is_not_found() {
    let h = harness();
    let (status, body) = call(
        &h.app,
        "GET",
        "/v1/worktrees?scope=current&cwd=%2Ftmp",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn current_scope_in_repo_without_github_remote_is_not_found() {
    let h = harness();
    h.vcs.add_repo("/src/local", repo_info("/src/local", None));
    let (status, body) = call(
        &h.app,
        "GET",
        "/v1/forge/prs?scope=current&cwd=%2Fsrc%2Flocal",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    assert!(body["error"]["hint"].is_string(), "{body}");

    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/projects",
        Some(json!({ "path": "/src/local" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "local");
    assert_eq!(body["repo"], "");
}

#[tokio::test]
async fn identity_is_saved_to_config() {
    let h = harness();
    let (status, body) = call(&h.app, "POST", "/v1/setup/identity", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["login"], "octocat");
    let saved = Config::load_user(&h.state.paths).unwrap();
    assert_eq!(saved.user.login.as_deref(), Some("octocat"));
}

#[tokio::test]
async fn shutdown_route_signals_shutdown() {
    let h = harness();
    let waiter = tokio::spawn(h.state.shutdown_requested());
    let (status, _) = call(&h.app, "POST", "/v1/daemon/shutdown", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
        .await
        .unwrap()
        .unwrap();
}

use std::time::Duration;

use vett_core::event::{EventKind, NewEvent};

async fn read_until(body: &mut Body, needle: &str) -> String {
    let mut seen = String::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !seen.contains(needle) {
            let frame = body.frame().await.expect("stream ended early").unwrap();
            if let Ok(data) = frame.into_data() {
                seen.push_str(&String::from_utf8_lossy(&data));
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}; got {seen:?}"));
    seen
}

fn sse_request(last_event_id: Option<&str>) -> Request<Body> {
    let mut b = Request::builder().uri("/v1/events");
    if let Some(id) = last_event_id {
        b = b.header("last-event-id", id);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn sse_replays_after_last_event_id_then_streams_live() {
    let h = harness();
    for n in 1..=2 {
        h.state
            .events
            .emit(NewEvent {
                kind: EventKind::DaemonStarted,
                project: None,
                payload: json!({ "n": n }),
            })
            .await
            .unwrap();
    }
    let resp = h.app.clone().oneshot(sse_request(Some("1"))).await.unwrap();
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let mut body = resp.into_body();

    let replay = read_until(&mut body, "id: 2").await;
    assert!(
        !replay.contains("id: 1\n"),
        "event 1 must not be replayed: {replay}"
    );
    assert!(replay.contains("event: daemon.started"));

    h.register("/src/widget", "acme/widget").await;
    let live = read_until(&mut body, "id: 3").await;
    assert!(live.contains("event: project.registered"));
    assert!(live.contains("\"kind\":\"project.registered\""));
}

#[tokio::test]
async fn sse_stream_ends_on_shutdown() {
    let h = harness();
    let mut body = h
        .app
        .clone()
        .oneshot(sse_request(None))
        .await
        .unwrap()
        .into_body();
    h.state.request_shutdown();
    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match body.frame().await {
                None => break,
                Some(Ok(_)) => {}
                Some(Err(e)) => panic!("stream error: {e}"),
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "SSE stream did not end after shutdown");
}

#[tokio::test]
async fn sse_stream_announces_shutdown_before_ending() {
    let h = harness();
    let body = h
        .app
        .clone()
        .oneshot(sse_request(None))
        .await
        .unwrap()
        .into_body();
    h.state.request_shutdown();
    let text = tokio::time::timeout(Duration::from_secs(2), body.collect())
        .await
        .expect("SSE stream did not end after shutdown")
        .unwrap()
        .to_bytes();
    let text = String::from_utf8_lossy(&text);
    assert!(text.ends_with("event: shutdown\ndata: {}\n\n"), "{text:?}");
}

#[tokio::test]
async fn run_serves_on_a_private_socket_and_refuses_a_second_instance() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(home.path());
    vett_paths::ensure_private_dir(&paths.runtime_dir).unwrap();
    std::fs::write(paths.socket(), "stale").unwrap();

    let first = tokio::spawn(vett_daemon::run(vett_daemon::RunOptions {
        packages: std::sync::Arc::new(vett_daemon::packages::NoPackages),
        paths: paths.clone(),
    }));
    let socket = paths.socket();
    tokio::time::timeout(Duration::from_secs(5), async {
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon did not start");

    let mode = std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let run_mode = std::fs::metadata(&paths.runtime_dir)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(run_mode, 0o700);

    let second = vett_daemon::run(vett_daemon::RunOptions {
        packages: std::sync::Arc::new(vett_daemon::packages::NoPackages),
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    assert!(
        second.downcast_ref::<vett_daemon::LockError>().is_some(),
        "{second:#}"
    );

    // Ask the first instance to stop through its own API.
    let stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/daemon/shutdown")
        .header("host", "vett")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .unwrap();
    assert_eq!(
        sender.send_request(req).await.unwrap().status(),
        StatusCode::ACCEPTED
    );

    tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .expect("daemon did not exit")
        .unwrap()
        .unwrap();
    assert!(!socket.exists(), "socket file should be removed on exit");
}

#[tokio::test]
async fn unknown_path_returns_not_found_envelope() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(body["error"]["message"], "no such endpoint: GET /v1/nope");
}

#[tokio::test]
async fn malformed_json_body_returns_usage_envelope() {
    let h = harness();
    let req = Request::builder()
        .method("POST")
        .uri("/v1/projects")
        .header("content-type", "application/json")
        .body(Body::from("not json"))
        .unwrap();
    let resp = h.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).expect("envelope JSON");
    assert_eq!(body["error"]["code"], "usage");
}

#[tokio::test]
async fn bad_query_returns_usage_envelope() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/forge/prs?state=bogus", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "usage");
}

#[tokio::test]
async fn wrong_method_returns_usage_envelope() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/daemon/shutdown", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "usage");
    assert_eq!(
        body["error"]["message"],
        "method GET not allowed for /v1/daemon/shutdown"
    );
}

#[tokio::test]
async fn sse_replay_is_paged_and_ends_at_the_limit() {
    let h = harness();
    for n in 0..1005 {
        h.state
            .events
            .emit(NewEvent {
                kind: EventKind::DaemonStarted,
                project: None,
                payload: json!({ "n": n }),
            })
            .await
            .unwrap();
    }
    let resp = h.app.clone().oneshot(sse_request(Some("0"))).await.unwrap();
    let bytes = tokio::time::timeout(Duration::from_secs(10), resp.into_body().collect())
        .await
        .expect("truncated replay must end the stream, not hang")
        .unwrap()
        .to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(text.matches("event: daemon.started").count(), 1000);
    assert!(text.contains("id: 1000\n") && !text.contains("id: 1001\n"));
}

#[tokio::test]
async fn failed_start_leaves_no_socket_and_records_its_error() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(home.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), "[user]\nlogn = \"typo\"\n").unwrap();

    let err = vett_daemon::run(vett_daemon::RunOptions {
        packages: std::sync::Arc::new(vett_daemon::packages::NoPackages),
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    let body = vett_daemon::startup_error_body(&err);
    assert_eq!(body.code, vett_api::ErrorCode::Invalid);
    assert!(body.message.contains("logn"), "{body:?}");
    assert!(!paths.socket().exists(), "no socket may be left behind");
    let recorded: vett_api::ErrorBody =
        serde_json::from_slice(&std::fs::read(paths.startup_error_file()).unwrap()).unwrap();
    assert_eq!(recorded, body);

    // Fixing the config lets the next start succeed, and it clears the recorded error.
    std::fs::remove_file(paths.config_file()).unwrap();
    let daemon = tokio::spawn(vett_daemon::run(vett_daemon::RunOptions {
        packages: std::sync::Arc::new(vett_daemon::packages::NoPackages),
        paths: paths.clone(),
    }));
    let socket = paths.socket();
    tokio::time::timeout(Duration::from_secs(5), async {
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("daemon did not start");
    assert!(!paths.startup_error_file().exists());
    daemon.abort();
}

async fn emit_n(h: &Harness, n: u64) {
    for i in 0..n {
        h.state
            .events
            .emit(NewEvent {
                kind: EventKind::DaemonStarted,
                project: None,
                payload: json!({ "n": i }),
            })
            .await
            .unwrap();
    }
}

/// Serves the harness app on a real Unix socket for `vett_client`.
fn serve_on_socket(h: &Harness, dir: &std::path::Path) -> std::path::PathBuf {
    let run = dir.join("run");
    vett_paths::ensure_private_dir(&run).unwrap();
    let socket = run.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = h.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

async fn next_event(
    stream: &mut vett_client::EventStream,
) -> Option<Result<vett_api::EventDto, vett_client::ClientError>> {
    use futures::StreamExt;
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("timed out waiting for the event stream")
}

#[tokio::test]
async fn client_stream_resumes_past_the_replay_limit_then_goes_live_and_ends_on_shutdown() {
    let h = harness();
    emit_n(&h, 1005).await;
    let dir = tempfile::tempdir().unwrap();
    let client = vett_client::Client::new(serve_on_socket(&h, dir.path()));
    let mut stream = client.events(vett_client::Since::After(0)).await.unwrap();
    let mut seqs = Vec::new();
    for _ in 0..1005 {
        seqs.push(next_event(&mut stream).await.unwrap().unwrap().seq);
    }
    assert_eq!(seqs, (1..=1005).collect::<Vec<u64>>());

    h.register("/src/widget", "acme/widget").await;
    let live = next_event(&mut stream).await.unwrap().unwrap();
    assert_eq!((live.seq, live.kind.as_str()), (1006, "project.registered"));

    h.state.request_shutdown();
    assert!(
        next_event(&mut stream).await.is_none(),
        "stream must end after shutdown"
    );
}

#[tokio::test]
async fn client_stream_from_now_skips_history() {
    let h = harness();
    emit_n(&h, 3).await;
    let dir = tempfile::tempdir().unwrap();
    let client = vett_client::Client::new(serve_on_socket(&h, dir.path()));
    let mut stream = client.events(vett_client::Since::Now).await.unwrap();
    h.register("/src/widget", "acme/widget").await;
    let first = next_event(&mut stream).await.unwrap().unwrap();
    assert_eq!((first.seq, first.kind.as_str()), (4, "project.registered"));
}

#[tokio::test]
async fn refused_runtime_dir_gets_no_error_file_and_symlinks_are_not_followed() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(home.path());
    // A pre-existing, non-private runtime dir with a planted symlink at the temp path.
    std::fs::create_dir_all(&paths.runtime_dir).unwrap();
    std::fs::set_permissions(&paths.runtime_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let victim = home.path().join("victim");
    std::fs::write(&victim, "untouched").unwrap();
    let tmp = paths.startup_error_file().with_extension("json.tmp");
    std::os::unix::fs::symlink(&victim, &tmp).unwrap();

    let err = vett_daemon::run(vett_daemon::RunOptions {
        packages: std::sync::Arc::new(vett_daemon::packages::NoPackages),
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    assert_eq!(
        vett_daemon::startup_error_body(&err).code,
        vett_api::ErrorCode::Invalid
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
    assert!(!paths.startup_error_file().exists());
}

#[tokio::test]
async fn task_lifecycle_over_http() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;

    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "Fix login", "project": "widget", "owned_paths": ["src/**"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["slug"], "fix-login");
    assert_eq!(task["project"], "widget");
    assert_eq!(task["status"], "planned");
    assert_eq!(task["branch"], "fix/login");
    assert_eq!(task["owned_paths"], json!(["src/**"]));
    assert!(
        task["worktree"]
            .as_str()
            .unwrap()
            .ends_with("worktrees/widget/fix-login"),
        "{task}"
    );

    let (status, list) = call(&h.app, "GET", "/v1/tasks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, shown) = call(&h.app, "GET", "/v1/tasks/fix-login", None).await;
    assert_eq!(shown, task);
    let by_id = format!("/v1/tasks/{}", task["id"].as_str().unwrap());
    assert_eq!(call(&h.app, "GET", &by_id, None).await.1, task);

    let (status, launched) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/launched",
        Some(json!({ "mode": "plan", "effort": "high", "terminal": "kitty" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(launched["slug"], "fix-login");
    let (status, bad) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/launched",
        Some(json!({ "effort": "high" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

    let (status, abandoned) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({ "remove_worktree": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{abandoned}");
    assert_eq!(abandoned["status"], "abandoned");

    let (status, refused) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/launched",
        Some(json!({ "mode": "plan", "terminal": "kitty" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["error"]["code"], "invalid");

    let (status, again) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["error"]["code"], "refused");

    let (status, deleted) = call(
        &h.app,
        "DELETE",
        "/v1/tasks/fix-login?remove_worktree=true&delete_branch=true",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["slug"], "fix-login");
    assert_eq!(deleted["branch_deleted"], true);
    assert!(deleted.get("branch_error").is_none());

    let (status, list) = call(&h.app, "GET", "/v1/tasks", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn task_create_uses_cwd_and_reports_errors() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;

    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "a", "cwd": "/src/widget/src" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["project"], "widget");
    assert_eq!(task["repo"], "acme/widget");

    let (status, by_repo) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "1613-crash", "project": "acme/widget" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{by_repo}");
    assert_eq!(by_repo["project"], "widget");
    let (status, listed) = call(&h.app, "GET", "/v1/tasks", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed[0]["repo"], "acme/widget");

    let (status, dup) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "A", "project": "widget" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["error"]["code"], "conflict");
    assert!(dup["error"]["hint"].is_string());

    let (status, neither) = call(&h.app, "POST", "/v1/tasks", Some(json!({ "name": "b" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{neither}");
    assert_eq!(neither["error"]["code"], "usage");

    let (status, kind) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "c", "project": "widget", "kind": "nonsense" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}");

    let (status, missing) = call(&h.app, "GET", "/v1/tasks/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");

    let (status, gone) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "d", "cwd": "/elsewhere" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");
}

#[tokio::test]
async fn removing_a_project_with_tasks_is_refused() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "a", "project": "widget" })),
    )
    .await;
    let (status, body) = call(&h.app, "DELETE", "/v1/projects/widget", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
}

async fn wait_for_state(app: &Router, id: &str, want: &str) -> Value {
    for _ in 0..200 {
        let (_, job) = call(app, "GET", &format!("/v1/builds/{id}"), None).await;
        if job["state"] == want {
            return job;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("build {id} never reached {want}");
}

fn submit(command: &str) -> Value {
    json!({ "command": command, "cwd": "/tmp", "requested_by": "octocat" })
}

#[tokio::test]
async fn builds_queue_run_and_report() {
    let h = harness();
    let (status, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(a["short_id"].as_str().unwrap().len(), 8);
    let a_id = a["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &a_id, "running").await;

    let (_, b) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    let b_id = b["id"].as_str().unwrap().to_string();
    // The pump after submit runs in the background; wait for it to record why `b` waits.
    let mut queued = Value::Null;
    for _ in 0..200 {
        queued = call(&h.app, "GET", &format!("/v1/builds/{b_id}"), None)
            .await
            .1;
        if queued["waiting"].is_string() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["waiting"], "all 1 build slots are busy");

    let (_, status_dto) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_dto["builds_running"], 1);
    assert_eq!(status_dto["builds_queued"], 1);

    h.runner
        .finish("make a", vett_core::build::BuildOutcome::Exited(3));
    let done = wait_for_state(&h.app, &a_id, "failed").await;
    assert_eq!(done["exit_code"], 3);
    assert!(done["waiting"].is_null());
    wait_for_state(&h.app, &b_id, "running").await;

    let (status, cancelled) = call(
        &h.app,
        "POST",
        &format!("/v1/builds/{b_id}/cancel"),
        Some(json!({ "reason": "cancelled by octocat" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    let b = wait_for_state(&h.app, &b_id, "cancelled").await;
    assert_eq!(b["reason"], "cancelled by octocat");

    let (_, active) = call(&h.app, "GET", "/v1/builds", None).await;
    assert_eq!(active.as_array().unwrap().len(), 0);
    let (_, all) = call(&h.app, "GET", "/v1/builds?all=true", None).await;
    assert_eq!(all.as_array().unwrap().len(), 2);

    let (status, again) = call(
        &h.app,
        "POST",
        &format!("/v1/builds/{b_id}/cancel"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
}

#[tokio::test]
async fn short_ids_differ_for_builds_made_together_and_resolve() {
    let h = harness();
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let (_, b) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    let (a_short, b_short) = (
        a["short_id"].as_str().unwrap(),
        b["short_id"].as_str().unwrap(),
    );
    assert_ne!(a_short, b_short);
    // Ids made together share their leading characters; the short id is the end of the id.
    assert!(a["id"].as_str().unwrap().ends_with(a_short));
    for (short, full) in [(a_short, &a["id"]), (b_short, &b["id"])] {
        let (status, job) = call(&h.app, "GET", &format!("/v1/builds/{short}"), None).await;
        assert_eq!(status, StatusCode::OK, "{job}");
        assert_eq!(&job["id"], full);
    }
}

#[tokio::test]
async fn build_log_is_read_by_offset() {
    let h = harness();
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let id = a["id"].as_str().unwrap().to_string();
    let log = std::path::PathBuf::from(a["log"].as_str().unwrap());
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "line one\nline two\n").unwrap();

    let (status, chunk) = call(&h.app, "GET", &format!("/v1/builds/{id}/log?max=9"), None).await;
    assert_eq!(status, StatusCode::OK, "{chunk}");
    assert_eq!(chunk["data"], "line one\n");
    assert_eq!(chunk["next_offset"], 9);
    assert_eq!(chunk["finished"], false);

    wait_for_state(&h.app, &id, "running").await;
    h.runner
        .finish("make a", vett_core::build::BuildOutcome::Exited(0));
    wait_for_state(&h.app, &id, "succeeded").await;
    let (_, rest) = call(
        &h.app,
        "GET",
        &format!("/v1/builds/{id}/log?offset=9"),
        None,
    )
    .await;
    assert_eq!(rest["data"], "line two\n");
    assert_eq!(rest["finished"], true);
    let (_, end) = call(
        &h.app,
        "GET",
        &format!("/v1/builds/{id}/log?offset=18"),
        None,
    )
    .await;
    assert_eq!(end["data"], "");

    let short = &id[id.len() - 6..];
    let (status, _) = call(&h.app, "GET", &format!("/v1/builds/{short}"), None).await;
    assert_eq!(status, StatusCode::OK, "suffixes resolve");
}

#[tokio::test]
async fn build_requests_are_validated() {
    let h = harness();
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": "relative" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": "/tmp", "priority": "urgent" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, _) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": " ", "cwd": "/tmp" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn builds_left_running_are_cancelled_on_startup() {
    use vett_core::build::BuildState;
    use vett_core::ports::BuildStore;
    let h = harness();
    let mut leftover = vett_testkit::builders::build_job(500, "old", "2026-11-25T10:00:00Z");
    leftover.state = BuildState::Running;
    h.store.insert_build(&leftover).await.unwrap();

    assert_eq!(h.state.start_builds().await.unwrap(), 1);
    let (_, job) = call(&h.app, "GET", &format!("/v1/builds/{}", leftover.id), None).await;
    assert_eq!(job["state"], "cancelled");
    assert_eq!(job["reason"], "daemon restarted");
    assert_eq!(h.runner.started(), Vec::<String>::new());
}

#[tokio::test]
async fn stopping_lets_running_builds_finish_and_refuses_new_ones() {
    use vett_core::ports::BuildStore;
    let mut config = Config::default();
    config.builds.max_concurrent = Some(1);
    config.builds.stop_grace_secs = 5;
    let h = harness_with(config);
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let a_id = a["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &a_id, "running").await;
    let (_, b) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    let b_id = b["id"].as_str().unwrap().to_string();

    let state = h.state.clone();
    let stop = tokio::spawn(async move { state.stop_builds().await });
    // The queued build is cancelled at once; the running one may finish within the grace.
    let b = wait_for_state(&h.app, &b_id, "cancelled").await;
    assert_eq!(b["reason"], "daemon stopped");
    let (status, refused) = call(&h.app, "POST", "/v1/builds", Some(submit("make c"))).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
    assert_eq!(refused["error"]["code"], "unavailable");
    assert!(!stop.is_finished());

    h.runner
        .finish("make a", vett_core::build::BuildOutcome::Exited(0));
    tokio::time::timeout(std::time::Duration::from_secs(2), stop)
        .await
        .expect("stop returns once the running build ended")
        .unwrap();
    let a = wait_for_state(&h.app, &a_id, "succeeded").await;
    assert!(a["reason"].is_null(), "{a}");

    // Nothing starts once stopping, not even a row that appears queued.
    h.store
        .insert_build(&vett_testkit::builders::build_job(
            900,
            "late",
            "2026-11-26T10:00:00Z",
        ))
        .await
        .unwrap();
    h.state.pump_builds();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(h.runner.started(), vec!["make a".to_string()]);
}

#[tokio::test]
async fn stopping_cancels_builds_still_running_after_the_grace() {
    let mut config = Config::default();
    config.builds.max_concurrent = Some(1);
    config.builds.stop_grace_secs = 0;
    let h = harness_with(config);
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let a_id = a["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &a_id, "running").await;

    tokio::time::timeout(std::time::Duration::from_secs(2), h.state.stop_builds())
        .await
        .expect("stop returns once the cancelled build was recorded");
    let (_, a) = call(&h.app, "GET", &format!("/v1/builds/{a_id}"), None).await;
    assert_eq!(a["state"], "cancelled");
    assert_eq!(a["reason"], "daemon stopped");
}

#[tokio::test]
async fn builds_belong_to_the_registered_project_containing_cwd() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    let (status, inside) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make a", "cwd": "/src/widget/sub" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inside}");
    assert_eq!(inside["project"], "widget");
    let (_, outside) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    assert!(outside["project"].is_null(), "{outside}");
    // Submitting never registers a project.
    let (_, projects) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(projects.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn builds_in_a_task_worktree_belong_to_that_task() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.register("/src/gadget", "acme/gadget").await;
    let (_, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "fix login", "project": "gadget" })),
    )
    .await;
    let worktree = task["worktree"].as_str().unwrap();
    for cwd in [worktree.to_string(), format!("{worktree}/src/deep")] {
        let (status, job) = call(
            &h.app,
            "POST",
            "/v1/builds",
            Some(json!({ "command": "make", "cwd": cwd })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{job}");
        assert_eq!(job["task"], task["id"], "{job}");
        assert_eq!(job["project"], "gadget", "{job}");
    }
    // A sibling path that merely shares the prefix is not inside the worktree.
    let (_, sibling) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": format!("{worktree}-other") })),
    )
    .await;
    assert!(sibling["task"].is_null(), "{sibling}");

    // An abandoned task's worktree no longer attributes builds.
    call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({})),
    )
    .await;
    let (_, after) = call(
        &h.app,
        "POST",
        "/v1/builds",
        Some(json!({ "command": "make", "cwd": worktree })),
    )
    .await;
    assert!(after["task"].is_null(), "{after}");
    // Nothing was registered along the way.
    let (_, projects) = call(&h.app, "GET", "/v1/projects", None).await;
    assert_eq!(projects.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn responses_carry_the_daemon_version() {
    let h = harness();
    for uri in ["/v1/health", "/v1/no-such-route"] {
        let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let resp = h.app.clone().oneshot(req).await.unwrap();
        assert_eq!(
            resp.headers().get("x-vett-version").unwrap(),
            vett_api::VERSION,
            "{uri}"
        );
        assert_eq!(
            resp.headers().get("x-vett-build").unwrap(),
            vett_api::build::fingerprint(),
            "{uri}"
        );
    }
}

#[tokio::test]
async fn shutdown_if_idle_is_refused_while_builds_are_active() {
    let h = harness();
    let (status, _) = call(&h.app, "POST", "/v1/daemon/shutdown?if_idle=true", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);

    let h = harness();
    let (_, a) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
    let a_id = a["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &a_id, "running").await;
    let (_, b) = call(&h.app, "POST", "/v1/builds", Some(submit("make b"))).await;
    assert!(b["id"].is_string());
    let waiter = tokio::spawn(h.state.shutdown_requested());
    let (status, body) = call(&h.app, "POST", "/v1/daemon/shutdown?if_idle=true", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    // Still serving, and not asked to shut down.
    let (status, _) = call(&h.app, "GET", "/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), waiter)
            .await
            .is_err()
    );
}

// ---- reviews ----

use vett_core::review::{DraftComment, ReviewDraft, ReviewOutcome, Severity, Side, Verdict};
use vett_testkit::builders::review_request;

const PR7: &str = "https://github.com/acme/widget/pull/7";

async fn wait_for_review(app: &Router, id: &str, want: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..200 {
        let (_, run) = call(app, "GET", &format!("/v1/reviews/{id}"), None).await;
        if run["state"] == want {
            return run;
        }
        last = run;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("review {id} never reached {want}; last {last}");
}

async fn wait_until(mut check: impl FnMut() -> bool, what: &str) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

fn draft() -> ReviewDraft {
    ReviewDraft {
        verdict: Verdict::RequestChanges,
        summary: "Two problems.".into(),
        comments: vec![
            DraftComment {
                path: "src/lib.rs".into(),
                line: 3,
                side: Side::Right,
                body: "This panics on empty input.".into(),
                severity: Severity::Major,
                included: true,
            },
            DraftComment {
                path: "src/lib.rs".into(),
                line: 9,
                side: Side::Right,
                body: "Typo.".into(),
                severity: Severity::Nit,
                included: true,
            },
        ],
    }
}

impl Harness {
    /// Registers acme/widget at /src/widget with PR #7 awaiting review at `head-7`.
    async fn with_review_request(&self) {
        self.register("/src/widget", "acme/widget").await;
        self.forge
            .add_review_request(review_request("acme/widget", 7, "2026-11-20T00:00:00Z"));
        self.vcs.set_pr_head("/src/widget", 7, "head-7");
    }

    async fn start_review(&self, body: Value) -> Value {
        let (status, runs) = call(&self.app, "POST", "/v1/reviews/start", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{runs}");
        runs[0].clone()
    }

    /// Starts a review of PR #7 and lets the fake agent draft it.
    async fn drafted_review(&self) -> String {
        let run = self
            .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
            .await;
        let id = run["id"].as_str().unwrap().to_string();
        wait_for_review(&self.app, &id, "running").await;
        let agent = self.agent.clone();
        wait_until(|| !agent.running().is_empty(), "the agent to start").await;
        self.agent.finish(PR7, ReviewOutcome::Drafted(draft()));
        wait_for_review(&self.app, &id, "drafted").await;
        id
    }
}

#[tokio::test]
async fn reviews_are_requested_started_drafted_edited_and_posted() {
    let h = harness();
    h.with_review_request().await;

    let (status, requests) = call(&h.app, "GET", "/v1/reviews/requests", None).await;
    assert_eq!(status, StatusCode::OK, "{requests}");
    let pr = &requests["items"][0];
    assert_eq!(
        (&pr["project"], &pr["repo"], &pr["number"], &pr["head_sha"]),
        (
            &json!("widget"),
            &json!("acme/widget"),
            &json!(7),
            &json!("head-7")
        )
    );
    assert!(pr["review"].is_null(), "{pr}");

    let run = h
        .start_review(
            json!({ "prs": [{ "project": "acme/widget", "number": 7 }], "effort": "high" }),
        )
        .await;
    assert_eq!(run["state"], "queued");
    assert_eq!(run["effort"], "high");
    assert_eq!(run["project"], "widget");
    assert_eq!(run["short_id"].as_str().unwrap().len(), 8);
    assert!(run["draft"].is_null());
    let id = run["id"].as_str().unwrap().to_string();
    wait_for_review(&h.app, &id, "running").await;
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;
    assert_eq!(h.agent.started()[0].effort, vett_core::review::Effort::High);

    let (_, status_dto) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_dto["reviews_running"], 1);
    assert_eq!(status_dto["reviews_queued"], 0);

    h.agent.finish(PR7, ReviewOutcome::Drafted(draft()));
    let drafted = wait_for_review(&h.app, &id, "drafted").await;
    assert_eq!(drafted["draft"]["verdict"], "request_changes");
    assert_eq!(drafted["draft"]["comments"][1]["severity"], "nit");
    assert_eq!(drafted["draft"]["comments"][1]["side"], "right");
    // The slot is freed once the outcome is recorded.
    let state = h.state.clone();
    for _ in 0..200 {
        if state.reviews.running_count().await == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (_, status_dto) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(
        (
            &status_dto["reviews_running"],
            &status_dto["reviews_drafted"]
        ),
        (&json!(0), &json!(1))
    );

    // The request now points at the drafted review; starting again returns it.
    let (_, requests) = call(&h.app, "GET", "/v1/reviews/requests?project=widget", None).await;
    assert_eq!(requests["items"][0]["review"]["id"], id.as_str());
    assert_eq!(requests["items"][0]["review"]["state"], "drafted");
    let again = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    assert_eq!(again["id"], id.as_str());
}

#[tokio::test]
async fn drafted_reviews_are_edited_and_posted() {
    let h = harness();
    h.with_review_request().await;
    let id = h.drafted_review().await;
    let (_, drafted) = call(&h.app, "GET", &format!("/v1/reviews/{id}"), None).await;

    // The comment verdict is never allowed, on save or on post.
    let mut legacy = drafted["draft"].clone();
    legacy["verdict"] = json!("comment");
    let (status, err) = call(
        &h.app,
        "PUT",
        &format!("/v1/reviews/{id}/draft"),
        Some(legacy),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(
        err["error"]["message"],
        "a review must approve or request changes; the comment verdict is not allowed"
    );
    let (_, still) = call(&h.app, "GET", &format!("/v1/reviews/{id}"), None).await;
    assert_eq!(
        still["draft"]["verdict"], "request_changes",
        "draft unchanged"
    );

    // Edit: drop the nit, approve.
    let mut edited = drafted["draft"].clone();
    edited["verdict"] = json!("approve");
    edited["comments"][1]["included"] = json!(false);
    let short = drafted["short_id"].as_str().unwrap();
    let (status, after) = call(
        &h.app,
        "PUT",
        &format!("/v1/reviews/{short}/draft"),
        Some(edited.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(after["draft"]["verdict"], "approve");
    assert_eq!(after["draft"]["comments"][1]["included"], false);
    let mut bad = edited.clone();
    bad["verdict"] = json!("lgtm");
    let (status, err) = call(&h.app, "PUT", &format!("/v1/reviews/{id}/draft"), Some(bad)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("approve"),
        "{err}"
    );
    let mut bad = edited.clone();
    bad["comments"][0]["line"] = json!(0);
    let (status, _) = call(&h.app, "PUT", &format!("/v1/reviews/{id}/draft"), Some(bad)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    // The head moved: refused unless allow_stale.
    h.forge.set_pr_head("acme/widget", 7, "head-8");
    let (status, err) = call(
        &h.app,
        "POST",
        &format!("/v1/reviews/{id}/post"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["code"], "conflict");
    assert!(
        err["error"]["hint"].as_str().unwrap().contains("head-7"),
        "{err}"
    );
    let (status, posted) = call(
        &h.app,
        "POST",
        &format!("/v1/reviews/{id}/post"),
        Some(json!({ "allow_stale": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{posted}");
    assert_eq!(posted["state"], "posted");
    assert!(posted["posted_at"].is_string());
    let sent = h.forge.posted();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].2.commit_id, "head-7");
    assert_eq!(
        sent[0].2.comments.len(),
        1,
        "only included comments are posted"
    );

    // Posting twice is refused.
    let (status, err) = call(&h.app, "POST", &format!("/v1/reviews/{id}/post"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["code"], "refused");

    let (_, listed) = call(&h.app, "GET", "/v1/reviews?state=posted", None).await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let (_, none) = call(&h.app, "GET", "/v1/reviews?state=queued,running", None).await;
    assert_eq!(none.as_array().unwrap().len(), 0);
    let (status, _) = call(&h.app, "GET", "/v1/reviews?state=done", None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn review_starts_are_validated() {
    let h = harness();
    h.with_review_request().await;
    for (body, want) in [
        (json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            json!({ "pending": true, "prs": [{ "project": "widget", "number": 7 }] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "prs": [{ "project": "widget", "number": 7 }], "older_than_secs": 60 }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "prs": [{ "project": "widget", "number": 7 }], "effort": "huge" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "prs": [{ "project": "gizmo", "number": 7 }] }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "prs": [{ "project": "widget", "number": 99 }] }),
            StatusCode::NOT_FOUND,
        ),
        (json!({ "prs": "seven" }), StatusCode::BAD_REQUEST),
    ] {
        let (status, err) = call(&h.app, "POST", "/v1/reviews/start", Some(body.clone())).await;
        assert_eq!(status, want, "{body} -> {err}");
    }
    let (status, err) = call(&h.app, "GET", "/v1/reviews/nope-not-there", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    let (status, _) = call(&h.app, "GET", "/v1/reviews/requests?project=gizmo", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_repository_registered_twice_is_ambiguous_by_slug() {
    let h = harness();
    let first = h.register("/src/widget", "acme/widget").await;
    let second = h.register("/src/widget-2", "acme/widget").await;
    let (status, err) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "acme/widget", "number": 7 }] })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    for p in [first, second] {
        assert!(message.contains(p["name"].as_str().unwrap()), "{message}");
    }
}

#[tokio::test]
async fn pending_reviews_start_every_old_enough_request() {
    let h = harness();
    h.with_review_request().await;
    let mut recent = review_request("acme/widget", 8, "2099-01-01T00:00:00Z");
    recent.title = "too new".into();
    h.forge.add_review_request(recent);
    let mut wip = review_request("acme/widget", 9, "2026-11-01T00:00:00Z");
    wip.is_draft = true;
    h.forge.add_review_request(wip);

    let (status, runs) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "pending": true, "older_than_secs": 3600, "project": "widget", "effort": "low" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{runs}");
    let runs = runs.as_array().unwrap();
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        (&runs[0]["number"], &runs[0]["effort"]),
        (&json!(7), &json!("low"))
    );
}

#[tokio::test]
async fn without_an_agent_the_daemon_serves_but_starting_reviews_is_dependency_missing() {
    use vett_core::ports::ReviewStore;
    use vett_daemon::agent::{MissingAgent, missing};
    let h = harness_with_agent(
        Config::default(),
        Some(Arc::new(MissingAgent(missing("claude", None)))),
    );
    h.with_review_request().await;
    let (status, requests) = call(&h.app, "GET", "/v1/reviews/requests", None).await;
    assert_eq!(status, StatusCode::OK, "{requests}");

    let (status, err) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }] })),
    )
    .await;
    assert_eq!(status.as_u16(), 424, "{err}");
    assert_eq!(err["error"]["code"], "dependency_missing");
    assert!(
        err["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("install Claude Code"),
        "{err}"
    );
    let (_, listed) = call(&h.app, "GET", "/v1/reviews", None).await;
    assert_eq!(listed.as_array().unwrap().len(), 0, "nothing was queued");

    // A review queued earlier (e.g. by a daemon that had the agent) fails with the reason.
    let mut queued = vett_testkit::builders::review_run(700, 7, "2026-11-25T10:00:00Z");
    queued.project = h.state.projects.list().await.unwrap()[0].id;
    h.store.insert_review(&queued).await.unwrap();
    h.state.pump_reviews();
    let failed = wait_for_review(&h.app, &queued.id.to_string(), "failed").await;
    assert!(
        failed["reason"].as_str().unwrap().contains("Claude Code"),
        "{failed}"
    );
}

#[tokio::test]
async fn review_log_is_read_by_offset() {
    let h = harness();
    h.with_review_request().await;
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    let id = run["id"].as_str().unwrap().to_string();
    let log = std::path::PathBuf::from(run["log"].as_str().unwrap());
    assert!(
        log.ends_with(format!("logs/reviews/{id}.log")),
        "{}",
        log.display()
    );
    let (_, empty) = call(&h.app, "GET", &format!("/v1/reviews/{id}/log"), None).await;
    assert_eq!(
        (&empty["data"], &empty["next_offset"]),
        (&json!(""), &json!(0))
    );
    std::fs::write(&log, "line one\nline €\n").unwrap();

    let (status, chunk) = call(&h.app, "GET", &format!("/v1/reviews/{id}/log?max=9"), None).await;
    assert_eq!(status, StatusCode::OK, "{chunk}");
    assert_eq!(chunk["data"], "line one\n");
    assert_eq!(chunk["next_offset"], 9);
    assert_eq!(chunk["finished"], false);
    // A chunk ending inside the euro sign stops before it.
    let (_, part) = call(
        &h.app,
        "GET",
        &format!("/v1/reviews/{id}/log?offset=9&max=6"),
        None,
    )
    .await;
    assert_eq!(
        (&part["data"], &part["next_offset"]),
        (&json!("line "), &json!(14))
    );

    wait_for_review(&h.app, &id, "running").await;
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;
    h.agent
        .finish(PR7, ReviewOutcome::Failed("agent crashed".into()));
    let failed = wait_for_review(&h.app, &id, "failed").await;
    assert_eq!(failed["reason"], "agent crashed");
    let (_, rest) = call(
        &h.app,
        "GET",
        &format!("/v1/reviews/{id}/log?offset=14"),
        None,
    )
    .await;
    assert_eq!(rest["data"], "€\n");
    assert_eq!(rest["finished"], true);
    assert_eq!(rest["state"], "failed");
}

#[tokio::test]
async fn reviews_are_cancelled_and_discarded() {
    let mut config = Config::default();
    config.agents.max_review = 1;
    let h = harness_with(config);
    h.with_review_request().await;
    h.forge
        .add_review_request(review_request("acme/widget", 8, "2026-11-21T00:00:00Z"));
    h.vcs.set_pr_head("/src/widget", 8, "head-8");
    let (_, runs) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }, { "project": "widget", "number": 8 }] })),
    )
    .await;
    let a = runs[0]["id"].as_str().unwrap().to_string();
    let b = runs[1]["id"].as_str().unwrap().to_string();
    wait_for_review(&h.app, &a, "running").await;
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;

    // Queued: cancelled at once, with the default reason.
    let (status, cancelled) = call(&h.app, "POST", &format!("/v1/reviews/{b}/cancel"), None).await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["reason"], "cancelled");
    // Running: the agent is stopped and the reason kept.
    let (status, _) = call(
        &h.app,
        "POST",
        &format!("/v1/reviews/{a}/cancel"),
        Some(json!({ "reason": "not needed" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let a_run = wait_for_review(&h.app, &a, "cancelled").await;
    assert_eq!(a_run["reason"], "not needed");
    let (status, err) = call(&h.app, "POST", &format!("/v1/reviews/{a}/cancel"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["code"], "refused");

    // Drafted: discarded, draft kept.
    let c = h.drafted_review().await;
    let (_, discarded) = call(
        &h.app,
        "POST",
        &format!("/v1/reviews/{c}/cancel"),
        Some(json!({})),
    )
    .await;
    assert_eq!(discarded["state"], "cancelled");
    assert!(discarded["draft"].is_object());
}

#[tokio::test]
async fn ended_reviews_are_deleted_with_their_log() {
    let h = harness();
    h.with_review_request().await;
    let (_, runs) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }] })),
    )
    .await;
    let queued = runs[0]["id"].as_str().unwrap().to_string();
    // Not ended: refused, with what to do.
    let (status, err) = call(&h.app, "DELETE", &format!("/v1/reviews/{queued}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{err}");
    assert_eq!(err["error"]["hint"], "cancel it first, then delete it");

    let c = h.drafted_review().await;
    let id: vett_core::ids::ReviewId = c.parse().unwrap();
    let log = h.state.reviews.paths().log(id);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "agent output").unwrap();
    let short = &c[c.len() - 8..];
    let (status, gone) = call(&h.app, "DELETE", &format!("/v1/reviews/{short}"), None).await;
    assert_eq!(status, StatusCode::OK, "{gone}");
    assert_eq!(gone["id"], c.as_str());
    assert_eq!(gone["state"], "drafted");
    assert!(!log.exists(), "the log is removed");
    let (status, _) = call(&h.app, "GET", &format!("/v1/reviews/{c}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&h.app, "DELETE", &format!("/v1/reviews/{c}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reviews_left_running_are_requeued_on_startup_and_run_again() {
    use vett_core::ports::ReviewStore;
    use vett_core::review::ReviewState;
    let h = harness();
    h.with_review_request().await;
    let project = h.state.projects.list().await.unwrap()[0].id;
    // The pull request the harness can fetch.
    let mut left = vett_testkit::builders::review_run(500, 7, "2026-11-25T10:00:00Z");
    left.project = project;
    left.state = ReviewState::Running;
    h.store.insert_review(&left).await.unwrap();

    assert_eq!(h.state.start_reviews().await.unwrap().requeued, 1);
    let again = wait_for_review(&h.app, &left.id.to_string(), "running").await;
    assert_eq!(again["interruptions"], 1, "{again}");
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status["recovered"]["reviews_requeued"], 1, "{status}");
    assert_eq!(status["recovered"]["reviews_failed"], 0, "{status}");
}

#[tokio::test]
async fn stopping_cancels_queued_reviews_and_running_ones_after_the_grace() {
    let mut config = Config::default();
    config.agents.max_review = 1;
    config.builds.stop_grace_secs = 0;
    let h = harness_with(config);
    h.with_review_request().await;
    h.forge
        .add_review_request(review_request("acme/widget", 8, "2026-11-21T00:00:00Z"));
    let (_, runs) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }, { "project": "widget", "number": 8 }] })),
    )
    .await;
    let a = runs[0]["id"].as_str().unwrap().to_string();
    let b = runs[1]["id"].as_str().unwrap().to_string();
    wait_for_review(&h.app, &a, "running").await;
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;

    tokio::time::timeout(std::time::Duration::from_secs(5), h.state.stop_work())
        .await
        .expect("stop returns once the cancelled review was recorded");
    for id in [&a, &b] {
        let (_, run) = call(&h.app, "GET", &format!("/v1/reviews/{id}"), None).await;
        assert_eq!(run["state"], "cancelled", "{run}");
        assert_eq!(run["reason"], "daemon stopped", "{run}");
    }
    let (status, refused) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }] })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{refused}");
}

#[tokio::test]
async fn shutdown_if_idle_is_refused_while_reviews_are_active() {
    let h = harness();
    h.with_review_request().await;
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    wait_for_review(&h.app, run["id"].as_str().unwrap(), "running").await;
    let (status, body) = call(&h.app, "POST", "/v1/daemon/shutdown?if_idle=true", None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("reviews")
    );
}

#[tokio::test]
async fn review_events_reach_the_event_stream() {
    let h = harness();
    h.with_review_request().await;
    let resp = h.app.clone().oneshot(sse_request(None)).await.unwrap();
    let mut body = resp.into_body();
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    let seen = read_until(&mut body, "event: review.started").await;
    assert!(seen.contains("event: review.queued"), "{seen}");
    assert!(seen.contains(run["id"].as_str().unwrap()), "{seen}");
}

#[tokio::test]
async fn client_review_methods_work_against_the_daemon() {
    let h = harness();
    h.with_review_request().await;
    let dir = tempfile::tempdir().unwrap();
    let client = vett_client::Client::new(serve_on_socket(&h, dir.path()));

    let requests = client.review_requests(None).await.unwrap();
    assert_eq!(requests.items[0].number, 7);
    let started = client
        .start_reviews(&vett_api::StartReviewsRequest {
            prs: vec![vett_api::ReviewPrRef {
                project: "widget".into(),
                number: 7,
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    let key = started[0].short_id.clone();
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;
    h.agent.finish(PR7, ReviewOutcome::Drafted(draft()));
    wait_for_review(&h.app, &started[0].id, "drafted").await;

    let shown = client.review(&key).await.unwrap();
    let mut draft = shown.draft.unwrap();
    draft.comments.truncate(1);
    let edited = client.edit_review_draft(&key, &draft).await.unwrap();
    assert_eq!(edited.draft.unwrap().comments.len(), 1);
    let listed = client
        .reviews(&vett_api::ReviewListParams {
            state: Some("drafted".into()),
            limit: 10,
            project: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    let chunk = client
        .review_log(&key, &vett_api::ReviewLogParams::default())
        .await
        .unwrap();
    assert!(chunk.finished);
    let posted = client.post_review(&key, false).await.unwrap();
    assert_eq!(posted.state, "posted");
    let err = client.cancel_review(&key, None).await.unwrap_err();
    assert_eq!(err.body().code, vett_api::ErrorCode::Refused);
}

// ---- review guides ----

/// A project whose root is a real directory holding review guides.
async fn guided(h: &Harness) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap().join("widget");
    std::fs::create_dir_all(root.join(".claude/agents")).unwrap();
    std::fs::write(
        root.join(".claude/agents/pr-reviewer.md"),
        "---\nname: pr-reviewer\n---\n# Standards\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".vett/prompts")).unwrap();
    std::fs::write(root.join(".vett/prompts/review.md"), "vett guide").unwrap();
    std::fs::write(dir.path().join("outside.md"), "secret").unwrap();
    let root_str = root.to_str().unwrap();
    h.register(root_str, "acme/widget").await;
    h.forge
        .add_review_request(review_request("acme/widget", 7, "2026-11-20T00:00:00Z"));
    h.forge
        .add_review_request(review_request("acme/widget", 8, "2026-11-20T00:00:00Z"));
    h.vcs.set_pr_head(root_str, 7, "head-7");
    h.vcs.set_pr_head(root_str, 8, "head-8");
    (dir, root)
}

#[tokio::test]
async fn review_guides_are_listed_remembered_and_forgotten() {
    let h = harness();
    let (_dir, _root) = guided(&h).await;
    let (status, info) = call(&h.app, "GET", "/v1/projects/widget/review-guides", None).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["project"], "widget");
    assert_eq!(
        info["candidates"],
        json!([
            { "path": ".claude/agents/pr-reviewer.md", "size": 38 },
            { "path": ".vett/prompts/review.md", "size": 10 },
        ])
    );
    assert!(info["remembered"].is_null());

    let put = |body: Value| {
        call(
            &h.app,
            "PUT",
            "/v1/projects/widget/review-guide",
            Some(body),
        )
    };
    let (status, info) =
        put(json!({ "mode": "always", "path": "./.vett/prompts/review.md" })).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(
        info["remembered"],
        json!({ "mode": "always", "path": ".vett/prompts/review.md" })
    );
    // The slug selects the project too.
    let (_, info) = call(
        &h.app,
        "GET",
        "/v1/projects/acme%2Fwidget/review-guides",
        None,
    )
    .await;
    assert_eq!(info["remembered"]["mode"], "always");

    for (body, want) in [
        (
            json!({ "mode": "always", "path": "../outside.md" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            json!({ "mode": "always", "path": "nope.md" }),
            StatusCode::NOT_FOUND,
        ),
        (
            json!({ "mode": "always", "path": ".claude" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "mode": "sometimes" }), StatusCode::BAD_REQUEST),
    ] {
        let (status, err) = put(body.clone()).await;
        assert_eq!(status, want, "{body} -> {err}");
    }
    let (_, info) = call(&h.app, "GET", "/v1/projects/widget/review-guides", None).await;
    assert_eq!(
        info["remembered"]["path"], ".vett/prompts/review.md",
        "unchanged"
    );

    let (status, info) = put(json!({ "mode": "never" })).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert_eq!(info["remembered"], json!({ "mode": "never" }));
    let (status, info) = call(&h.app, "DELETE", "/v1/projects/widget/review-guide", None).await;
    assert_eq!(status, StatusCode::OK, "{info}");
    assert!(info["remembered"].is_null());

    let (status, _) = call(&h.app, "GET", "/v1/projects/gizmo/review-guides", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reviews_start_with_the_default_none_or_a_path_guide() {
    let h = harness();
    let (_dir, root) = guided(&h).await;
    for n in 9..=11 {
        h.forge
            .add_review_request(review_request("acme/widget", n, "2026-11-20T00:00:00Z"));
        // Without a head the run fails its fetch, racing the dedup check below.
        h.vcs
            .set_pr_head(root.to_str().unwrap(), n, &format!("head-{n}"));
    }
    // Nothing remembered: default is no guide.
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    assert!(run["guide"].is_null(), "{run}");
    let agent = h.agent.clone();
    wait_until(|| !agent.running().is_empty(), "the agent to start").await;
    assert_eq!(h.agent.started()[0].guide, None);
    h.agent.finish(PR7, ReviewOutcome::Drafted(draft()));

    let (status, _) = call(
        &h.app,
        "PUT",
        "/v1/projects/widget/review-guide",
        Some(json!({ "mode": "always", "path": ".claude/agents/pr-reviewer.md" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 8 }] }))
        .await;
    assert_eq!(
        run["guide"],
        json!({ "path": ".claude/agents/pr-reviewer.md", "size": 12 })
    );
    // The stored size is the persona's (frontmatter removed); the agent gets that text.
    let id = run["id"].as_str().unwrap().to_string();
    let agent = h.agent.clone();
    wait_until(|| agent.started().len() == 2, "the second review to start").await;
    let spec = h.agent.started().remove(1);
    assert_eq!(spec.guide.unwrap().content, "# Standards\n");
    let (_, shown) = call(&h.app, "GET", &format!("/v1/reviews/{id}"), None).await;
    assert_eq!(shown["guide"]["path"], ".claude/agents/pr-reviewer.md");
    let (_, listed) = call(&h.app, "GET", "/v1/reviews", None).await;
    assert_eq!(listed[0]["guide"]["size"], 12);

    // "none" overrides the remembered guide; a per-project path overrides "none".
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 9 }], "guide": "none" }))
        .await;
    assert!(run["guide"].is_null(), "{run}");
    let run = h
        .start_review(json!({
            "prs": [{ "project": "widget", "number": 10 }],
            "guide": "none",
            "guides": { "acme/widget": { "path": ".vett/prompts/review.md" } },
        }))
        .await;
    assert_eq!(run["guide"]["path"], ".vett/prompts/review.md");

    // A path that cannot be read fails the start: escaping, missing.
    for (guide, want) in [
        (
            json!({ "path": "../outside.md" }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (json!({ "path": "missing.md" }), StatusCode::NOT_FOUND),
        (json!("sometimes"), StatusCode::BAD_REQUEST),
    ] {
        let body = json!({ "prs": [{ "project": "widget", "number": 11 }], "guide": guide });
        let (status, err) = call(&h.app, "POST", "/v1/reviews/start", Some(body.clone())).await;
        assert_eq!(status, want, "{body} -> {err}");
    }
    let (_, listed) = call(&h.app, "GET", "/v1/reviews?limit=50", None).await;
    assert_eq!(
        listed.as_array().unwrap().len(),
        4,
        "nothing queued for #11"
    );

    // A start deduplicated to an existing run reads no guide, so a bad one does not fail it.
    let body = json!({ "prs": [{ "project": "widget", "number": 10 }], "guide": { "path": "missing.md" } });
    let (status, runs) = call(&h.app, "POST", "/v1/reviews/start", Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{runs}");
    assert_eq!(runs[0]["guide"]["path"], ".vett/prompts/review.md");

    // A remembered guide that went bad: the port's hint stays, the remembered one follows.
    let (status, _) = call(
        &h.app,
        "PUT",
        "/v1/projects/widget/review-guide",
        Some(json!({ "mode": "always", "path": ".claude/agents/pr-reviewer.md" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    std::fs::remove_file(root.join(".claude/agents/pr-reviewer.md")).unwrap();
    std::os::unix::fs::symlink(
        root.parent().unwrap().join("outside.md"),
        root.join(".claude/agents/pr-reviewer.md"),
    )
    .unwrap();
    let body = json!({ "prs": [{ "project": "widget", "number": 11 }] });
    let (status, err) = call(&h.app, "POST", "/v1/reviews/start", Some(body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    let hint = err["error"]["hint"].as_str().unwrap_or_default();
    assert!(
        hint.contains("review guides must live in the project's own clone"),
        "{err}"
    );
    assert!(
        hint.contains("it is part of the review selection of widget"),
        "{err}"
    );
}

#[tokio::test]
async fn client_review_guide_methods_work_against_the_daemon() {
    let h = harness();
    let (_dir, root) = guided(&h).await;
    let dir = tempfile::tempdir().unwrap();
    let client = vett_client::Client::new(serve_on_socket(&h, dir.path()));
    let root = root.to_str().unwrap();

    let info = client.review_guides(root).await.unwrap();
    assert_eq!(info.candidates.len(), 2);
    assert_eq!(info.remembered, None);
    let info = client
        .set_review_guide(
            "acme/widget",
            &vett_api::GuideChoiceDto::Always {
                path: format!("{root}/.vett/prompts/review.md"),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        info.remembered,
        Some(vett_api::GuideChoiceDto::Always {
            path: ".vett/prompts/review.md".into()
        })
    );
    let err = client
        .set_review_guide(
            "widget",
            &vett_api::GuideChoiceDto::Always {
                path: "nope.md".into(),
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.body().code, vett_api::ErrorCode::NotFound);
    let info = client.forget_review_guide("widget").await.unwrap();
    assert_eq!(info.remembered, None);
}

mod ci {
    use vett_core::ci::{Job, JobStep};
    use vett_testkit::builders::workflow_run;

    use super::*;

    async fn world() -> Harness {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.register("/src/gadget", "acme/gadget").await;
        let mut failing = workflow_run("acme/widget", 50_298_346_094, "2026-11-26T10:00:00Z");
        failing.conclusion = Some("failure".into());
        failing.updated_at = "2026-11-26T10:01:00Z".parse().unwrap();
        failing.pr = Some(7);
        h.forge.add_run(failing);
        h.forge
            .add_run(workflow_run("acme/gadget", 2, "2026-11-26T11:00:00Z"));
        let job = Job {
            id: 9,
            name: "test".into(),
            status: "completed".into(),
            conclusion: Some("failure".into()),
            started_at: None,
            completed_at: None,
            url: "https://ci/9".into(),
            steps: vec![JobStep {
                number: 1,
                name: "make".into(),
                status: "completed".into(),
                conclusion: Some("failure".into()),
            }],
        };
        h.forge.set_jobs("acme/widget", 50_298_346_094, vec![job]);
        h.forge.set_job_log(
            "acme/widget",
            9,
            "2026-11-26T10:00:59Z \u{1b}[31mbad\u{1b}[0m\n2026-11-26T10:01:00Z ##[error]exit 2\nbye\n",
        );
        h
    }

    #[tokio::test]
    async fn runs_across_projects_and_of_one() {
        let h = world().await;
        let (status, body) = call(&h.app, "GET", "/v1/forge/ci/runs", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["items"][0]["repo"], "acme/gadget");
        let failing = &body["items"][1];
        assert_eq!(failing["id"], 50_298_346_094_u64);
        assert_eq!(
            (&failing["failed"], &failing["duration_ms"], &failing["pr"]),
            (&json!(true), &json!(60_000), &json!(7))
        );
        let one = "/v1/forge/ci/runs?project=widget&limit=5&refresh=true";
        let (_, body) = call(&h.app, "GET", one, None).await;
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        let bad = "/v1/forge/ci/runs?repo=nobody%2Fhere";
        let (status, _) = call(&h.app, "GET", bad, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn jobs_log_and_rerun() {
        let h = world().await;
        let jobs = "/v1/forge/ci/jobs?repo=acme%2Fwidget&run=50298346094";
        let (status, body) = call(&h.app, "GET", jobs, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["items"][0]["steps"][0]["failed"], true);
        let log = "/v1/forge/ci/log?repo=acme%2Fwidget&job=9";
        let (_, body) = call(&h.app, "GET", log, None).await;
        assert_eq!(
            body,
            json!({"text": "bad\nerror: exit 2", "truncated": false})
        );
        let (_, body) = call(&h.app, "GET", &format!("{log}&max=15"), None).await;
        assert_eq!(body, json!({"text": "error: exit 2", "truncated": true}));

        let req = json!({"repo": "acme/widget", "run": 50_298_346_094_u64});
        let (status, body) = call(&h.app, "POST", "/v1/forge/ci/rerun", Some(req.clone())).await;
        assert_eq!((status, &body), (StatusCode::OK, &req));
        assert_eq!(h.forge.reruns().len(), 1);
        let req = json!({"repo": "nobody/here", "run": 1});
        let (status, _) = call(&h.app, "POST", "/v1/forge/ci/rerun", Some(req)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(h.forge.reruns().len(), 1);
    }
}

mod milestones_and_labels {
    use vett_core::forge::{ItemKind, MilestoneState};
    use vett_core::project::RepoSlug;
    use vett_testkit::builders::{forge_item, label, milestone};
    use vett_testkit::fakes::ForgeEdit;

    use super::*;

    async fn world() -> Harness {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.register("/src/gadget", "acme/gadget").await;
        let mut m = milestone("acme/widget", 3, "v2.1");
        m.open_issues = 3;
        m.closed_issues = 1;
        h.forge.add_milestone(m);
        let mut closed = milestone("acme/widget", 1, "v1.0");
        closed.state = MilestoneState::Closed;
        h.forge.add_milestone(closed);
        h.forge.add_milestone(milestone("acme/gadget", 1, "g1"));
        h.forge.add_label(label("acme/widget", "bug"));
        h.forge.add_label(label("acme/widget", "wip"));
        h.forge.add_label(label("acme/gadget", "chore"));
        let mut item = forge_item("acme/widget", ItemKind::Issue, 1613, "2026-11-20T00:00:00Z");
        item.milestone = Some("v2.1".into());
        item.labels = vec!["wip".into()];
        item.body = "It crashes.".into();
        h.forge.add_item(item);
        h.forge.link_pr(
            "acme/widget",
            1613,
            vett_core::forge::LinkedPr {
                number: 1700,
                title: "Fix the crash".into(),
                author: "bob".into(),
                state: vett_core::forge::ItemState::Merged,
                url: "https://github.com/acme/widget/pull/1700".into(),
                base_ref: "main".into(),
                board_status: None,
            },
        );
        h.forge.add_project_item(
            "acme/widget",
            1613,
            (5, "Roadmap"),
            Some(("In Review", "YELLOW")),
        );
        h.forge.add_project_item(
            "acme/widget",
            1700,
            (5, "Roadmap"),
            Some(("Done", "PURPLE")),
        );
        h
    }

    #[tokio::test]
    async fn milestones_across_projects_with_percent_complete() {
        let h = world().await;
        let (status, body) = call(&h.app, "GET", "/v1/forge/milestones", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["repo"], "acme/gadget");
        assert_eq!(items[1]["title"], "v2.1");
        assert_eq!(items[1]["state"], "open");
        assert_eq!(items[1]["percent_complete"], 25);
        assert_eq!(items[1]["due_on"], Value::Null);
        assert_eq!(items[2]["state"], "closed");
        assert!(items[1]["open_high_priority"].is_u64(), "{body}");
        assert!(
            items[2].get("open_high_priority").is_none(),
            "closed: {body}"
        );
        assert_eq!(body["warnings"], json!([]));
    }

    #[tokio::test]
    async fn milestones_and_labels_narrow_to_a_repo_or_project() {
        let h = world().await;
        let (_, body) = call(
            &h.app,
            "GET",
            "/v1/forge/milestones?repo=acme%2Fwidget",
            None,
        )
        .await;
        assert_eq!(body["items"].as_array().unwrap().len(), 2);
        let (_, body) = call(&h.app, "GET", "/v1/forge/labels?project=gadget", None).await;
        assert_eq!(
            body["items"],
            json!([{"repo": "acme/gadget", "name": "chore", "color": "ededed", "description": ""}])
        );
        let (status, body) = call(&h.app, "GET", "/v1/forge/labels?repo=nobody%2Fhere", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, _) = call(&h.app, "GET", "/v1/forge/labels?repo=bad", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = call(
            &h.app,
            "GET",
            "/v1/forge/labels?repo=acme%2Fwidget&project=widget",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn an_issue_with_its_text_and_comments() {
        let h = world().await;
        let comment = |author: &str, body: &str| vett_core::forge::IssueComment {
            author: author.into(),
            body: body.into(),
        };
        h.forge
            .add_issue_comment("acme/widget", 1613, comment("bob", "Since v2."));
        h.forge
            .add_issue_comment("acme/widget", 1613, comment("eve", "Same here."));
        let show = |repo: &str, n: u32| format!("/v1/forge/issues/show?repo={repo}&number={n}");
        let (status, body) = call(&h.app, "GET", &show("acme%2Fwidget", 1613), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["body"], "It crashes.");
        assert_eq!(
            body["comments"],
            json!([
                {"author": "bob", "body": "Since v2."},
                {"author": "eve", "body": "Same here."},
            ])
        );
        for (repo, n) in [("acme%2Fwidget", 99), ("nobody%2Fhere", 1613)] {
            let (status, _) = call(&h.app, "GET", &show(repo, n), None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{repo}#{n}");
        }
    }

    #[tokio::test]
    async fn milestone_items_route() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/milestones/items?repo=acme%2Fwidget&number=3",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["items"][0]["number"], 1613);
        assert_eq!(body["items"][0]["kind"], "issue");
        assert_eq!(body["items"][0]["milestone"], "v2.1");
        assert_eq!(body["items"][0]["labels"], json!(["wip"]));
        assert_eq!(body["items"][0]["body"], "It crashes.");
        assert_eq!(
            body["items"][0]["linked_prs"],
            json!([{"number": 1700, "title": "Fix the crash", "author": "bob",
                    "state": "merged", "url": "https://github.com/acme/widget/pull/1700",
                    "board_status": {"project": "Roadmap", "name": "Done", "color": "PURPLE"}}])
        );
        assert_eq!(
            body["items"][0]["board_status"],
            json!({"project": "Roadmap", "name": "In Review", "color": "YELLOW"})
        );
        assert_eq!(body["warnings"], json!([]));
        let (status, _) = call(
            &h.app,
            "GET",
            "/v1/forge/milestones/items?repo=acme%2Fwidget",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn set_and_remove_a_milestone() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/1613/milestone",
            Some(json!({"kind": "issue", "milestone": "v2.1"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"repo": "acme/widget", "kind": "issue", "number": 1613, "change": "milestone", "milestone": "v2.1"})
        );
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/7/milestone",
            Some(json!({"kind": "pr", "milestone": null})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/7/milestone",
            Some(json!({"kind": "pr", "milestone": "v1.0"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "invalid");
        let repo = RepoSlug::new("acme", "widget");
        assert_eq!(
            h.forge.edits(),
            [
                ForgeEdit::Milestone {
                    repo: repo.clone(),
                    kind: ItemKind::Issue,
                    number: 1613,
                    milestone: Some("v2.1".into()),
                },
                ForgeEdit::Milestone {
                    repo,
                    kind: ItemKind::Pr,
                    number: 7,
                    milestone: None,
                },
            ]
        );
        let events = h.state.events.since(0, 100).await.unwrap();
        let updated: Vec<_> = events
            .iter()
            .filter(|e| e.kind.as_str() == "forge.item_updated")
            .collect();
        assert_eq!(updated.len(), 2);
    }

    #[tokio::test]
    async fn edit_labels_route() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/1613/labels",
            Some(json!({"kind": "issue", "add": ["bug"], "remove": ["wip"]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["change"], "labels");
        assert_eq!(body["add"], json!(["bug"]));
        assert_eq!(body["remove"], json!(["wip"]));
        assert_eq!(body["labels"], json!(["bug"]));
        assert_eq!(h.forge.items()[0].labels, ["bug"]);
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/1613/labels",
            Some(json!({"kind": "issue", "add": ["brand-new"]})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/nobody/here/1/labels",
            Some(json!({"kind": "issue", "add": ["bug"]})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/1613/labels",
            Some(json!({"kind": "epic", "add": ["bug"]})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(h.forge.edits().len(), 1);
    }

    #[tokio::test]
    async fn prs_and_issues_carry_milestone_and_labels() {
        let h = world().await;
        let mut p = pr(
            "acme/widget",
            7,
            "octocat",
            ItemState::Open,
            "2026-11-20T00:00:00Z",
        );
        p.milestone = Some("v2.1".into());
        p.labels = vec!["bug".into()];
        h.forge.add_pr(p);
        let (_, body) = call(&h.app, "GET", "/v1/forge/prs", None).await;
        assert_eq!(body["items"][0]["milestone"], "v2.1");
        assert_eq!(body["items"][0]["labels"], json!(["bug"]));
    }
}

mod item_links {
    use vett_core::project::RepoSlug;
    use vett_testkit::builders::label;
    use vett_testkit::fakes::ForgeEdit;

    use super::*;

    async fn world() -> Harness {
        let mut config = Config::default();
        config.projects.insert(
            "acme/widget".into(),
            vett_daemon::config::RepoConfig {
                board: Some(vett_core::forge::BoardRef::Number(3)),
                ..Default::default()
            },
        );
        let h = harness_with(config);
        h.register("/src/widget", "acme/widget").await;
        h.forge.add_label(label("acme/widget", "bug"));
        h.forge
            .add_board("acme/widget", 3, "Roadmap", &["Todo", "Ready", "Done"]);
        h
    }

    fn repo() -> RepoSlug {
        RepoSlug::new("acme", "widget")
    }

    #[tokio::test]
    async fn create_label_route() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/labels",
            Some(
                json!({"repo": "acme/widget", "name": "epic", "color": "#A2EEEF",
                        "description": "Big things"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"repo": "acme/widget", "name": "epic", "color": "a2eeef",
                   "description": "Big things"})
        );
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/labels",
            Some(json!({"repo": "acme/widget", "name": "BUG"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/labels",
            Some(json!({"repo": "nobody/here", "name": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/labels",
            Some(json!({"repo": "bad", "name": "x"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn parent_and_blocked_by_routes() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/12/parent",
            Some(json!({"parent": 7})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"repo": "acme/widget", "kind": "issue", "number": 12,
                   "change": "parent", "parent": 7})
        );
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/12/parent",
            Some(json!({"parent": null})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["parent"].is_null());
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/12/blocked-by",
            Some(json!({"by": 9, "blocked": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["change"], "blocked_by");
        assert_eq!(body["by"], 9);
        assert_eq!(body["blocked"], true);
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/12/blocked-by",
            Some(json!({"by": 12, "blocked": true})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            h.forge.edits(),
            [
                ForgeEdit::Parent {
                    repo: repo(),
                    child: 12,
                    parent: Some(7)
                },
                ForgeEdit::Parent {
                    repo: repo(),
                    child: 12,
                    parent: None
                },
                ForgeEdit::BlockedBy {
                    repo: repo(),
                    number: 12,
                    by: 9,
                    blocked: true
                },
            ]
        );
    }

    #[tokio::test]
    async fn status_route_moves_an_existing_item() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/40/status",
            Some(json!({"kind": "pr", "status": "Ready"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            json!({"repo": "acme/widget", "kind": "pr", "number": 40,
                   "change": "status", "board": "Roadmap", "status": "Ready"})
        );
        assert_eq!(
            h.forge.board_adds(),
            [(
                repo(),
                "https://github.com/acme/widget/pull/40".to_string(),
                Some("Ready".to_string())
            )]
        );
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/40/status",
            Some(json!({"kind": "pr", "status": "Nope"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn issues_are_created_as_sub_issues_and_blocked() {
        let h = world().await;
        let (status, c) = call(
            &h.app,
            "POST",
            "/v1/issues",
            Some(json!({"project": "widget", "title": "Child", "parent": 7,
                        "blocked_by": [9, 10]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{c}");
        let n = c["number"].as_u64().unwrap();
        assert_eq!(c["parent"], json!({"number": 7, "error": null}));
        assert_eq!(c["blocked_by"][1], json!({"number": 10, "error": null}));
        assert_eq!(
            h.forge.edits(),
            [
                ForgeEdit::Parent {
                    repo: repo(),
                    child: n,
                    parent: Some(7)
                },
                ForgeEdit::BlockedBy {
                    repo: repo(),
                    number: n,
                    by: 9,
                    blocked: true
                },
                ForgeEdit::BlockedBy {
                    repo: repo(),
                    number: n,
                    by: 10,
                    blocked: true
                },
            ]
        );
        // Without them, nothing is linked and the fields stay out of the way.
        let (_, c) = call(
            &h.app,
            "POST",
            "/v1/issues",
            Some(json!({"project": "widget", "title": "Plain"})),
        )
        .await;
        assert!(c.get("parent").is_none_or(Value::is_null), "{c}");
        assert_eq!(h.forge.edits().len(), 3);
    }
}

#[tokio::test]
async fn suggest_base_gathers_the_context_and_validates_the_pick() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.vcs
        .set_remote_branches("/src/widget", &["release/2.1", "main"]);
    h.forge
        .add_milestone(vett_testkit::builders::milestone("acme/widget", 3, "v2.1"));
    let mut issue = vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        40,
        "2026-11-01T00:00:00Z",
    );
    issue.milestone = Some("v2.1".into());
    h.forge.add_item(issue);
    h.forge.link_pr(
        "acme/widget",
        40,
        vett_core::forge::LinkedPr {
            number: 41,
            title: "Fix".into(),
            author: "a".into(),
            state: ItemState::Open,
            url: String::new(),
            base_ref: "release/2.1".into(),
            board_status: None,
        },
    );
    h.advisor.answer("release/2.1", "the linked PR\ntargets it");
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget", "issue": {"repo": "acme/widget", "number": 40}})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"base": "release/2.1", "reason": "the linked PR targets it", "default_branch": "main"})
    );
    let asked = h.advisor.asked();
    assert_eq!(asked[0].linked_pr_bases, ["release/2.1"]);
    assert_eq!(asked[0].milestone.as_deref(), Some("v2.1"));
    assert_eq!(asked[0].issue.as_ref().unwrap().number, 40);

    // An unknown pick becomes the default branch; nothing was created.
    h.advisor.answer("nope", "x");
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["base"], "main");
    assert!(
        body["reason"]
            .as_str()
            .unwrap()
            .contains("not a known branch")
    );
    let (_, tasks) = call(&h.app, "GET", "/v1/tasks", None).await;
    assert_eq!(tasks, json!([]));

    // A bad issue repository is invalid; a missing issue is not found.
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget", "issue": {"repo": "nope", "number": 1}})),
    )
    .await;
    assert_eq!(body["error"]["code"], "invalid", "{body}");
    assert_eq!(status.as_u16(), vett_api::ErrorCode::Invalid.http_status());
    let (_, body) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget", "issue": {"repo": "acme/widget", "number": 99}})),
    )
    .await;
    assert_eq!(body["error"]["code"], "not_found", "{body}");
}

#[tokio::test]
async fn suggest_base_without_claude_is_dependency_missing() {
    use vett_daemon::agent::{MissingAgent, missing};
    let h = harness_with_agent(
        Config::default(),
        Some(Arc::new(MissingAgent(missing("claude", None)))),
    );
    h.register("/src/widget", "acme/widget").await;
    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget"})),
    )
    .await;
    assert_eq!(body["error"]["code"], "dependency_missing", "{body}");
    assert_eq!(
        status.as_u16(),
        vett_api::ErrorCode::DependencyMissing.http_status()
    );
    assert!(
        body["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("install Claude Code")
    );
}

#[tokio::test]
async fn settings_resolve_project_then_global_then_system_and_report_the_source() {
    let mut config = Config::default();
    config.terminal.command = Some("/opt/My Term/kitty".into());
    let h = harness_with(config);
    h.register("/src/widget", "acme/widget").await;

    let (status, all) = call(&h.app, "GET", "/v1/settings", None).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["scope"], "global");
    let find = |doc: &Value, key: &str| -> Value {
        doc["settings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["key"] == key)
            .cloned()
            .unwrap_or_else(|| panic!("{key} missing"))
    };
    let max = find(&all, "review.max_comments");
    assert_eq!(
        (&max["value"], &max["source"]),
        (&json!(30), &json!("system"))
    );
    assert_eq!((&max["min"], &max["max"]), (&json!(1), &json!(200)));
    let terminal = find(&all, "apps.terminal");
    assert_eq!(terminal["source"], "global");
    assert_eq!(terminal["from_config"], true);
    assert_eq!(terminal["value"], "'/opt/My Term/kitty'");
    let editor = find(&all, "apps.editor");
    assert!(editor["value"].is_null());
    assert!(editor["default_hint"].as_str().unwrap().contains("VISUAL"));
    assert_eq!(
        find(&all, "agent.review.effort")["choices"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );

    // Global, then the project overrides it, then unsetting falls back again.
    let (status, set) = call(
        &h.app,
        "PUT",
        "/v1/settings/review.max_comments",
        Some(json!({ "value": "12" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(
        (&set["value"], &set["source"]),
        (&json!(12), &json!("global"))
    );
    let (status, set) = call(
        &h.app,
        "PUT",
        "/v1/settings/review.max_comments?project=widget",
        Some(json!({ "value": 5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(
        (&set["value"], &set["source"]),
        (&json!(5), &json!("project"))
    );
    assert_eq!(
        (&set["inherited"], &set["inherited_source"]),
        (&json!(12), &json!("global"))
    );
    let (_, project) = call(&h.app, "GET", "/v1/settings?project=acme/widget", None).await;
    assert_eq!(project["scope"], "widget");
    assert_eq!(project["project_root"], "/src/widget");
    assert_eq!(find(&project, "review.max_comments")["value"], 5);
    let (status, unset) = call(
        &h.app,
        "DELETE",
        "/v1/settings/review.max_comments?project=widget",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{unset}");
    assert_eq!(
        (&unset["value"], &unset["source"]),
        (&json!(12), &json!("global"))
    );
}

#[tokio::test]
async fn settings_are_validated_before_they_are_stored() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    for (uri, body, want) in [
        (
            "/v1/settings/nope",
            json!({"value": 1}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/v1/settings/review.max_comments",
            json!({"value": 0}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/v1/settings/agent.review.effort",
            json!({"value": "huge"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/v1/settings/apps.editor",
            json!({"value": "'unclosed"}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/v1/settings/context.review",
            json!({"value": ["../outside.md"]}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        // Project files are checked in its clone: this one does not exist.
        (
            "/v1/settings/context.review?project=widget",
            json!({"value": ["missing.md"]}),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/v1/settings/confirm.bulk?project=gizmo",
            json!({"value": true}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, err) = call(&h.app, "PUT", uri, Some(body.clone())).await;
        assert_eq!(status, want, "{uri} {body} -> {err}");
    }
}

#[tokio::test]
async fn the_review_profile_sets_effort_and_model_and_the_request_overrides_it() {
    let h = harness();
    h.with_review_request().await;
    for (key, value) in [
        ("agent.review.model", "opus"),
        ("agent.review.effort", "max"),
    ] {
        let (status, body) = call(
            &h.app,
            "PUT",
            &format!("/v1/settings/{key}?project=widget"),
            Some(json!({ "value": value })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let run = h
        .start_review(json!({ "prs": [{ "project": "widget", "number": 7 }] }))
        .await;
    assert_eq!(
        (&run["effort"], &run["model"]),
        (&json!("max"), &json!("opus"))
    );
    let agent = h.agent.clone();
    wait_until(|| !agent.started().is_empty(), "the agent to start").await;
    let spec = &h.agent.started()[0];
    assert_eq!(spec.model.as_deref(), Some("opus"));
    assert_eq!(spec.effort, vett_core::review::Effort::Max);
    assert_eq!(spec.max_comments, 30);

    let (status, err) = call(
        &h.app,
        "POST",
        "/v1/reviews/start",
        Some(json!({ "prs": [{ "project": "widget", "number": 7 }], "agent": "codex" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
}

#[tokio::test]
async fn suggest_base_runs_the_helper_profile_with_the_request_overrides() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.vcs.set_remote_branches("/src/widget", &["main"]);
    let (status, body) = call(
        &h.app,
        "PUT",
        "/v1/settings/agent.helper.model",
        Some(json!({ "value": "haiku" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    h.advisor.answer("main", "default");
    for body in [
        json!({"project": "widget"}),
        json!({"project": "widget", "model": "sonnet", "effort": "high"}),
    ] {
        let (status, out) = call(&h.app, "POST", "/v1/tasks/suggest-base", Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{out}");
    }
    let profiles = h.advisor.profiles();
    assert_eq!(profiles[0].model.as_deref(), Some("haiku"));
    assert_eq!(profiles[0].effort.as_deref(), Some("low"));
    assert_eq!(profiles[1].model.as_deref(), Some("sonnet"));
    assert_eq!(profiles[1].effort.as_deref(), Some("high"));
    let (status, err) = call(
        &h.app,
        "POST",
        "/v1/tasks/suggest-base",
        Some(json!({"project": "widget", "effort": "huge"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
    assert_eq!(h.advisor.profiles().len(), 2, "a bad override asks nothing");
}

mod authoring {
    use super::*;
    use vett_core::authoring::Comparison;

    async fn with_task(h: &Harness) {
        h.register("/src/widget", "acme/widget").await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/tasks",
            Some(json!({"name": "42-fix", "project": "widget"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        h.vcs.set_comparison(
            "/src/widget",
            "feat/42-fix",
            Comparison {
                base_rev: "b".into(),
                ahead: 1,
                stat: String::new(),
                diff: "+x".into(),
                diff_truncated: false,
                commits: vec!["Fix".into()],
            },
        );
    }

    fn merge_info(checks: Vec<vett_core::forge::CiCheck>) -> vett_core::forge::PrMergeInfo {
        vett_core::forge::PrMergeInfo {
            number: 5,
            state: vett_core::forge::ItemState::Open,
            is_draft: false,
            head_ref: "feat/42-fix".into(),
            head_sha: "abc".into(),
            mergeable: vett_core::forge::MergeState::Mergeable,
            checks,
            methods: vec![vett_core::forge::MergeMethod::Squash],
            base_ref: "main".into(),
            review_decision: None,
            closing_issues: Vec::new(),
            unresolved_threads: 0,
        }
    }

    #[tokio::test]
    async fn merging_a_pull_request_settles_its_task() {
        let h = harness();
        with_task(&h).await;
        h.forge
            .set_merge_info("acme/widget", merge_info(Vec::new()));

        let (status, bad) = call(
            &h.app,
            "POST",
            "/v1/forge/prs/acme/widget/5/merge",
            Some(json!({"method": "octopus"})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");

        let (status, d) = call(
            &h.app,
            "POST",
            "/v1/forge/prs/acme/widget/5/merge",
            Some(json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
        assert_eq!(d["method"], "squash");
        assert_eq!(d["already_merged"], false);
        assert_eq!(d["settled"], true);
        assert_eq!(d["task"]["slug"], "42-fix");
        assert_eq!(d["task"]["status"], "done");
        assert_eq!(d["task"]["pr_number"], 5);
    }

    #[tokio::test]
    async fn merging_is_refused_while_checks_fail() {
        let h = harness();
        with_task(&h).await;
        h.forge.set_merge_info(
            "acme/widget",
            merge_info(vec![vett_core::forge::CiCheck {
                name: "test".into(),
                state: vett_core::forge::CiConclusion::Failure,
                detail: String::new(),
                url: None,
            }]),
        );
        let (status, e) = call(
            &h.app,
            "POST",
            "/v1/forge/prs/acme/widget/5/merge",
            Some(json!({})),
        )
        .await;
        assert_ne!(status, StatusCode::OK, "{e}");
        assert!(e.to_string().contains("checks failing: test"), "{e}");
        assert_eq!(h.forge.merges(), Vec::new());
    }

    #[tokio::test]
    async fn pr_draft_then_create_records_the_number() {
        let h = harness();
        with_task(&h).await;
        let mut issue = vett_testkit::builders::forge_item(
            "acme/widget",
            vett_core::forge::ItemKind::Issue,
            42,
            "2026-11-01T00:00:00Z",
        );
        issue.milestone = Some("v2.1".into());
        h.forge.add_item(issue);
        h.writer.answer("Fix it", "Body");
        let (status, d) = call(
            &h.app,
            "POST",
            "/v1/tasks/42-fix/pr/draft",
            Some(json!({"effort": "low"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
        assert_eq!(d["title"], "Fix it");
        assert_eq!(d["body"], "Body\n\nCloses #42");
        assert_eq!(d["issue"]["milestone"], "v2.1");
        assert_eq!(h.writer.asked()[0].2.effort.as_deref(), Some("low"));
        let (status, c) = call(
            &h.app,
            "POST",
            "/v1/tasks/42-fix/pr",
            Some(json!({"title": "Fix it", "body": "Body", "draft": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{c}");
        assert_eq!(c["task"]["pr_number"], c["number"]);
        assert_eq!(c["open_in_browser"], false);
        // A second create finds the open PR: conflict (exit 4) with its URL.
        let (status, e) = call(
            &h.app,
            "POST",
            "/v1/tasks/42-fix/pr",
            Some(json!({"title": "Fix it"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{e}");
        assert!(e["error"]["hint"].as_str().unwrap().contains("/pull/"));
    }

    #[tokio::test]
    async fn issues_draft_from_a_description_create_and_board() {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        let (status, d) = call(
            &h.app,
            "POST",
            "/v1/issues/draft",
            Some(json!({"project": "widget", "description": "it crashes"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{d}");
        assert_eq!(d["generated"], true);
        let (status, c) = call(
            &h.app,
            "POST",
            "/v1/issues",
            Some(json!({"project": "widget", "title": "Crash", "body": "b"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{c}");
        assert!(c["url"].as_str().unwrap().contains("/issues/"));
        let (status, b) = call(&h.app, "GET", "/v1/projects/widget/board", None).await;
        assert_eq!(status, StatusCode::OK, "{b}");
        assert_eq!(b["configured"], false);
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/issues",
            Some(json!({"project": "widget", "title": "x", "labels": ["nope"]})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}

mod notifications {
    use super::*;
    use vett_core::event::{EventKind, NewEvent};
    use vett_core::services::notify::Polled;

    async fn set(h: &Harness, key: &str, value: Value) {
        let (code, body) = call(
            &h.app,
            "PUT",
            &format!("/v1/settings/{key}"),
            Some(json!({ "value": value })),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    async fn emit(h: &Harness, kind: EventKind, payload: Value) -> usize {
        let event = h
            .state
            .events
            .emit(NewEvent {
                kind,
                project: None,
                payload,
            })
            .await
            .unwrap();
        h.state.notify.on_event(&event).await
    }

    fn drafted() -> Value {
        json!({"repo": "acme/widget", "number": 7, "verdict": "approve", "comments": 1,
               "pr_url": PR7})
    }

    #[tokio::test]
    async fn nothing_notifies_until_enabled_and_each_toggle_gates_its_event() {
        let h = harness();
        assert_eq!(emit(&h, EventKind::ReviewDrafted, drafted()).await, 0);
        set(&h, "notifications.enabled", json!(true)).await;
        let cases = [
            (
                EventKind::ReviewDrafted,
                "notifications.review_drafted",
                drafted(),
            ),
            (
                EventKind::ReviewFailed,
                "notifications.review_failed",
                json!({"repo": "acme/widget", "number": 7, "reason": "boom"}),
            ),
            (
                EventKind::ReviewRequested,
                "notifications.review_requested",
                json!({"repo": "acme/widget", "number": 8, "title": "t", "author": "a"}),
            ),
            (
                EventKind::BuildFailed,
                "notifications.build_finished",
                json!({"command": "make", "exit_code": 2}),
            ),
            (
                EventKind::PrCreated,
                "notifications.created",
                json!({"repo": "acme/widget", "number": 9, "title": "x"}),
            ),
            (
                EventKind::IssueCreated,
                "notifications.created",
                json!({"repo": "acme/widget", "number": 10, "title": "y"}),
            ),
            (
                EventKind::WorkflowRunSettled,
                "notifications.workflow",
                json!({"task": "fix-login", "state": "waiting", "says": "Push?"}),
            ),
            (
                EventKind::CostCap,
                "notifications.cost_cap",
                json!({"level": "warn", "cap": "5.00", "spent": "4.00"}),
            ),
        ];
        for (kind, key, payload) in cases {
            // On by default.
            assert_eq!(emit(&h, kind, payload.clone()).await, 1, "{key}");
            set(&h, key, json!(false)).await;
            assert_eq!(emit(&h, kind, payload).await, 0, "{key} off");
            // Let the burst window pass so the throttle never holds one back.
            h.clock.advance_secs(11);
            set(&h, key, json!(true)).await;
        }
        // Successful builds only with build_success.
        let ok = json!({"command": "make", "exit_code": 0});
        assert_eq!(emit(&h, EventKind::BuildSucceeded, ok.clone()).await, 0);
        set(&h, "notifications.build_success", json!(true)).await;
        assert_eq!(emit(&h, EventKind::BuildSucceeded, ok).await, 1);
        assert_eq!(h.notifier.sent().len(), 9);
        assert_eq!(
            h.notifier.titles()[0],
            "vett: review drafted — acme/widget#7"
        );
        // A project's own setting mutes its events only.
        let project = h.register("/src/widget", "acme/widget").await;
        let id = project["id"].as_str().unwrap();
        let (code, _) = call(
            &h.app,
            "PUT",
            &format!("/v1/settings/notifications.review_drafted?project={id}"),
            Some(json!({ "value": false })),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        h.clock.advance_secs(11);
        let event = h
            .state
            .events
            .emit(NewEvent {
                kind: EventKind::ReviewDrafted,
                project: Some(id.parse().unwrap()),
                payload: drafted(),
            })
            .await
            .unwrap();
        assert_eq!(h.state.notify.on_event(&event).await, 0);
        assert_eq!(emit(&h, EventKind::ReviewDrafted, drafted()).await, 1);
    }

    #[tokio::test]
    async fn the_poller_seeds_first_then_announces_new_requests_once() {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.forge
            .add_review_request(review_request("acme/widget", 7, "2026-11-20T00:00:00Z"));
        // Off: nothing remembered.
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::Off
        );
        set(&h, "notifications.enabled", json!(true)).await;
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::Seeded(1)
        );
        h.forge
            .add_review_request(review_request("acme/widget", 8, "2026-11-21T00:00:00Z"));
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::New(1)
        );
        // Already seen, also after a restart (the set is in the store).
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::New(0)
        );
        let seen = vett_core::ports::StateStore::get_state(
            &*h.store,
            vett_core::notify::SEEN_REQUESTS_STATE,
        )
        .await
        .unwrap();
        assert_eq!(seen, Some(json!(["acme/widget#7", "acme/widget#8"])));
        let events = h.state.events.since(0, 100).await.unwrap();
        let requested: Vec<_> = events
            .iter()
            .filter(|e| e.kind == EventKind::ReviewRequested)
            .collect();
        assert_eq!(requested.len(), 1);
        assert_eq!(requested[0].payload["number"], 8);
        // Disabling forgets the set: enabling again seeds again.
        set(&h, "notifications.review_requested", json!(false)).await;
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::Off
        );
        set(&h, "notifications.review_requested", json!(true)).await;
        assert_eq!(
            h.state
                .notify
                .poll_requests(&h.state.reviews)
                .await
                .unwrap(),
            Polled::Seeded(2)
        );
    }

    #[tokio::test]
    async fn notify_test_sends_one_whatever_the_settings() {
        let h = harness();
        let (code, body) = call(&h.app, "POST", "/v1/notify/test", None).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"sent": true, "enabled": false}));
        assert_eq!(h.notifier.titles(), ["vett: test notification"]);
    }
}

fn remote_config(default: Option<&str>) -> Config {
    let mut config = Config::default();
    config.builds.max_concurrent = Some(1);
    config.builds.default_remote = default.map(str::to_string);
    for (name, max) in [("buildbox", 2), ("spare", 1)] {
        config.remote.insert(
            name.to_string(),
            vett_daemon::config::RemoteConfig {
                kind: "ssh".into(),
                host: format!("builder@{name}"),
                root: "/var/tmp/vett".into(),
                max_concurrent: max,
                use_mise: false,
                fallback_local: false,
                excludes: Vec::new(),
            },
        );
    }
    config
}

async fn submit_json(h: &Harness, body: Value) -> (StatusCode, Value) {
    call(&h.app, "POST", "/v1/builds", Some(body)).await
}

#[tokio::test]
async fn remote_builds_follow_flags_then_project_then_global_defaults() {
    let mut config = remote_config(Some("buildbox"));
    config.projects.insert(
        "acme/gadget".into(),
        vett_daemon::config::RepoConfig {
            builds: vett_daemon::config::RepoBuildsConfig {
                default_remote: Some("spare".into()),
            },
            ..Default::default()
        },
    );
    let h = harness_with(config);
    h.register("/src/widget", "acme/widget").await;
    h.register("/src/gadget", "acme/gadget").await;

    let cases = [
        (
            json!({"command": "w", "cwd": "/src/widget/app"}),
            "remote:buildbox",
        ),
        (
            json!({"command": "g", "cwd": "/src/gadget"}),
            "remote:spare",
        ),
        (
            json!({"command": "x", "cwd": "/src/gadget", "remote": "buildbox"}),
            "remote:buildbox",
        ),
        (
            json!({"command": "l", "cwd": "/src/widget", "local": true}),
            "local",
        ),
        // Outside every project the default does not apply.
        (json!({"command": "o", "cwd": "/elsewhere"}), "local"),
    ];
    for (body, target) in cases {
        let (status, job) = submit_json(&h, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}: {job}");
        assert_eq!(job["target"], target, "{body}: {job}");
    }
    let w = started_on(&h, "buildbox", "w").await;
    assert_eq!(w.project, "widget");
    assert_eq!(w.source_root, std::path::PathBuf::from("/src/widget"));
    assert_eq!(w.rel_cwd, std::path::PathBuf::from("app"));

    // The pump runs after each submit in the background: wait until both have started.
    let mut status = Value::Null;
    for _ in 0..200 {
        status = call(&h.app, "GET", "/v1/status", None).await.1;
        if status["remotes"][0]["running"] == 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let remotes = status["remotes"].as_array().unwrap();
    assert_eq!(remotes.len(), 2, "{status}");
    assert_eq!(remotes[0]["name"], "buildbox");
    assert_eq!(remotes[0]["max_concurrent"], 2);
    assert_eq!(remotes[0]["running"], 2, "{status}");
    assert_eq!(remotes[1]["name"], "spare");
}

#[tokio::test]
async fn remote_build_requests_are_validated() {
    let h = harness_with(remote_config(None));
    h.register("/src/widget", "acme/widget").await;
    let bad = [
        (
            json!({"command": "m", "cwd": "/src/widget", "remote": "buildbox", "local": true}),
            "usage",
        ),
        (
            json!({"command": "m", "cwd": "/src/widget", "remote": "nowhere"}),
            "invalid",
        ),
        (
            json!({"command": "m", "cwd": "/src/widget", "remote": "bad name"}),
            "invalid",
        ),
        // A remote build copies a registered project; there is none here.
        (
            json!({"command": "m", "cwd": "/elsewhere", "remote": "buildbox"}),
            "invalid",
        ),
    ];
    for (body, code) in bad {
        let (status, err) = submit_json(&h, body.clone()).await;
        assert_ne!(status, StatusCode::OK, "{body}");
        assert_eq!(err["error"]["code"], code, "{body}: {err}");
    }
    let (_, list) = call(&h.app, "GET", "/v1/builds?all=true", None).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn fetch_copies_from_a_succeeded_remote_build_only() {
    let h = harness_with(remote_config(None));
    h.register("/src/widget", "acme/widget").await;
    let (_, job) = submit_json(
        &h,
        json!({"command": "make", "cwd": "/src/widget", "remote": "buildbox"}),
    )
    .await;
    let id = job["id"].as_str().unwrap().to_string();
    wait_for_state(&h.app, &id, "running").await;
    let (status, err) = fetch(&h, &id, "/out", json!(["dist"])).await;
    assert_ne!(status, StatusCode::OK, "still running: {err}");
    assert_eq!(err["error"]["code"], "invalid", "{err}");

    h.remote("buildbox")
        .inner
        .finish("make", vett_core::build::BuildOutcome::Exited(0));
    wait_for_state(&h.app, &id, "succeeded").await;
    let (status, done) = fetch(&h, &id, "/out", json!(["dist/app", "./README"])).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["paths"], json!(["dist/app", "README"]));
    assert_eq!(done["build"]["id"], id.as_str());
    assert_eq!(h.remote("buildbox").fetches().len(), 1);

    for (dest, paths) in [
        ("/out", json!(["../x"])),
        ("rel", json!(["a"])),
        ("/out", json!([])),
    ] {
        let (status, err) = fetch(&h, &id, dest, paths.clone()).await;
        assert_ne!(status, StatusCode::OK, "{dest} {paths}: {err}");
        assert_eq!(err["error"]["code"], "invalid", "{dest} {paths}: {err}");
    }
    assert_eq!(h.remote("buildbox").fetches().len(), 1);
}

async fn started_on(h: &Harness, host: &str, cmd: &str) -> vett_core::ports::RemoteStage {
    for _ in 0..200 {
        let stages = h.remote(host).stages();
        if let Some(stage) = stages.into_iter().find(|s| s.command == cmd) {
            return stage;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{cmd} never started on {host}");
}

async fn fetch(h: &Harness, id: &str, dest: &str, paths: Value) -> (StatusCode, Value) {
    let uri = vett_api::routes::build_fetch(id);
    let body = json!({"destination": dest, "paths": paths});
    call(&h.app, "POST", &uri, Some(body)).await
}

// ---- task launch plans ----

/// A registered project with a real root holding the launch profile `fast`, its persona and a
/// context file, and a task `fix-login`.
async fn launchable(h: &Harness) -> std::path::PathBuf {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap().join("widget");
    std::fs::create_dir_all(root.join(".vett/profiles")).unwrap();
    std::fs::create_dir_all(root.join(".claude/agents")).unwrap();
    std::fs::write(
        root.join(".vett/profiles/fast.toml"),
        "model = \"haiku\"\neffort = \"low\"\npermission_mode = \"plan\"\n\
         persona = \".claude/agents/terse.md\"\ncontext = [\"docs/arch.md\"]\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".claude/agents/terse.md"),
        "---\nname: terse\n---\nBe terse.\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/arch.md"), "architecture").unwrap();
    std::fs::write(root.join("README.md"), "readme").unwrap();
    std::fs::write(dir.path().join("outside.md"), "secret").unwrap();
    // The directory lives as long as the test process needs it.
    std::mem::forget(dir);
    h.register(root.to_str().unwrap(), "acme/widget").await;
    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "Fix login", "project": "widget" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    root
}

#[tokio::test]
async fn a_launch_plan_follows_the_task_profile() {
    let h = harness();
    launchable(&h).await;
    let plan = |body: Value| {
        call(
            &h.app,
            "POST",
            "/v1/tasks/fix-login/launch-plan",
            Some(body),
        )
    };

    // Nothing selected: the defaults, no persona or context.
    let (status, none) = plan(json!({})).await;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none["mode"], "default");
    assert_eq!(none["persona"], Value::Null);
    assert_eq!(none["context"], json!([]));

    let (status, set) = call(
        &h.app,
        "PUT",
        "/v1/settings/profile.task?project=widget",
        Some(json!({ "value": "fast" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set}");
    let (status, fast) = plan(json!({})).await;
    assert_eq!(status, StatusCode::OK, "{fast}");
    assert_eq!(fast["profile"], "fast");
    assert_eq!(
        (&fast["model"], &fast["effort"], &fast["mode"]),
        (&json!("haiku"), &json!("low"), &json!("plan"))
    );
    assert_eq!(fast["persona"], "Be terse.\n");
    assert_eq!(fast["context"], json!(["docs/arch.md"]));

    // The flattened flags win over the profile; mentions are not read, and a mention of a
    // profile file takes it over.
    let (status, flags) = plan(json!({
        "model": "opus", "permission_mode": "acceptEdits",
        "mentions": ["./README.md", "docs/arch.md", "not/in/the/clone.rs"],
        "context": ["README.md"],
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{flags}");
    assert_eq!(flags["model"], "opus");
    assert_eq!(flags["effort"], "low");
    assert_eq!(flags["mode"], "acceptEdits");
    assert_eq!(flags["context"], json!([]));

    let (status, no_defaults) = plan(json!({ "no_context_defaults": true })).await;
    assert_eq!(status, StatusCode::OK, "{no_defaults}");
    assert_eq!(no_defaults["context"], json!([]));

    // Files come only from the clone: an escape or a missing file fails the plan.
    let (status, escape) = plan(json!({ "context": ["../outside.md"] })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{escape}");
    let (status, missing) = plan(json!({ "context": ["nope.md"] })).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, unknown) = plan(json!({ "profile": "ghost" })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{unknown}");
}

// ---- selection catalog, defaults and resolve ----

/// `launchable`'s project plus a user profile `calm` under the daemon's config directory.
async fn with_user_profile(h: &Harness) {
    launchable(h).await;
    let dir = h.state.paths.config_dir.join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("calm.toml"), "model = \"sonnet\"\n").unwrap();
}

#[tokio::test]
async fn the_selection_catalog_lists_profiles_personas_and_defaults() {
    let h = harness();
    with_user_profile(&h).await;
    let (status, cat) = call(&h.app, "GET", "/v1/projects/widget/selection", None).await;
    assert_eq!(status, StatusCode::OK, "{cat}");
    let profiles = cat["profiles"].as_array().unwrap();
    let find = |n: &str| profiles.iter().find(|p| p["name"] == n).unwrap();
    assert_eq!(find("fast")["origin"], "project");
    assert_eq!(find("fast")["shadowed"], false);
    assert_eq!(find("fast")["error"], Value::Null);
    assert!(
        find("fast")["path"]
            .as_str()
            .unwrap()
            .ends_with("fast.toml")
    );
    assert_eq!(find("calm")["origin"], "user");
    assert!(
        cat["personas"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "terse")
    );
    assert_eq!(cat["defaults"], json!({}));

    call(
        &h.app,
        "PUT",
        "/v1/projects/widget/defaults/task",
        Some(json!({"profile": "fast"})),
    )
    .await;
    let (_, cat) = call(&h.app, "GET", "/v1/projects/widget/selection", None).await;
    assert_eq!(cat["defaults"], json!({"profile.task": "fast"}));

    let (status, err) = call(&h.app, "GET", "/v1/projects/nope/selection", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
}

#[tokio::test]
async fn the_catalog_shows_a_broken_profile_with_its_error_and_a_shadowed_one_as_shadowed() {
    let h = harness();
    let root = launchable(&h).await;
    // A malformed project profile.
    std::fs::write(
        root.join(".vett/profiles/broken.toml"),
        "model = [unclosed\n",
    )
    .unwrap();
    // A user profile under the name of a project one.
    let dir = h.state.paths.config_dir.join("profiles");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("fast.toml"), "model = \"sonnet\"\n").unwrap();

    let (status, cat) = call(&h.app, "GET", "/v1/projects/widget/selection", None).await;
    assert_eq!(status, StatusCode::OK, "{cat}");
    let profiles = cat["profiles"].as_array().unwrap();
    let broken = profiles.iter().find(|p| p["name"] == "broken").unwrap();
    assert!(
        broken["error"].as_str().is_some_and(|e| !e.is_empty()),
        "{broken}"
    );
    let fast: Vec<&Value> = profiles.iter().filter(|p| p["name"] == "fast").collect();
    assert_eq!(fast.len(), 2, "{cat}");
    let project = fast.iter().find(|p| p["origin"] == "project").unwrap();
    let user = fast.iter().find(|p| p["origin"] == "user").unwrap();
    assert_eq!(project["shadowed"], false);
    assert_eq!(user["shadowed"], true);
}

#[tokio::test]
async fn one_profile_is_shown_and_a_missing_one_is_not_found() {
    let h = harness();
    with_user_profile(&h).await;
    let (status, p) = call(&h.app, "GET", "/v1/projects/widget/profiles/fast", None).await;
    assert_eq!(status, StatusCode::OK, "{p}");
    assert_eq!(p["name"], "fast");
    assert_eq!(p["origin"], "project");
    assert_eq!(p["model"], "haiku");
    assert_eq!(p["effort"], "low");
    assert_eq!(p["permission_mode"], "plan");
    assert_eq!(p["persona"], ".claude/agents/terse.md");
    assert_eq!(p["context"], json!(["docs/arch.md"]));
    assert!(
        p["path"]
            .as_str()
            .unwrap()
            .ends_with(".vett/profiles/fast.toml")
    );
    let (_, calm) = call(&h.app, "GET", "/v1/projects/widget/profiles/calm", None).await;
    assert_eq!(calm["origin"], "user");

    let (status, err) = call(&h.app, "GET", "/v1/projects/widget/profiles/ghost", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{err}");
    let (status, _) = call(
        &h.app,
        "GET",
        "/v1/projects/widget/profiles/bad%20name",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn defaults_are_set_and_forgotten_per_scope_and_report_what_they_cleared() {
    let h = harness();
    with_user_profile(&h).await;
    let (status, d) = call(
        &h.app,
        "PUT",
        "/v1/projects/widget/defaults/task",
        Some(json!({"profile": "fast"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{d}");
    assert_eq!(
        (&d["kind"], &d["profile"]),
        (&json!("task"), &json!("fast"))
    );
    assert!(d.get("cleared").is_none());
    let (_, s) = call(&h.app, "GET", "/v1/settings?project=widget", None).await;
    let task = s["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "profile.task")
        .unwrap();
    assert_eq!(
        (&task["value"], &task["source"]),
        (&json!("fast"), &json!("project"))
    );

    // A review profile clears the review persona of the same scope.
    call(
        &h.app,
        "PUT",
        "/v1/settings/persona.review?project=widget",
        Some(json!({"value": "docs/arch.md"})),
    )
    .await;
    let (status, d) = call(
        &h.app,
        "PUT",
        "/v1/projects/widget/defaults/review",
        Some(json!({"profile": "fast"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{d}");
    assert_eq!(d["cleared"], "persona.review");

    // The user scope.
    let (status, d) = call(
        &h.app,
        "PUT",
        "/v1/defaults/build",
        Some(json!({"profile": "calm"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{d}");
    let (_, s) = call(&h.app, "GET", "/v1/settings", None).await;
    let build = s["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "profile.build")
        .unwrap();
    assert_eq!(build["value"], "calm");

    let (status, d) = call(&h.app, "DELETE", "/v1/projects/widget/defaults/task", None).await;
    assert_eq!(status, StatusCode::OK, "{d}");
    assert_eq!((&d["kind"], &d["profile"]), (&json!("task"), &Value::Null));
    let (status, d) = call(&h.app, "DELETE", "/v1/defaults/build", None).await;
    assert_eq!(status, StatusCode::OK, "{d}");

    // A bad kind and a bad profile name are both usage errors.
    let (status, _) = call(
        &h.app,
        "PUT",
        "/v1/defaults/chat",
        Some(json!({"profile": "fast"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &h.app,
        "PUT",
        "/v1/projects/widget/defaults/task",
        Some(json!({"profile": "bad name"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn resolving_a_selection_previews_without_storing_anything() {
    let h = harness();
    with_user_profile(&h).await;
    let (status, none) = call(
        &h.app,
        "POST",
        "/v1/projects/widget/selection/resolve",
        Some(json!({"kind": "task"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none["profile"], Value::Null);
    assert_eq!(none["context"], json!([]));
    assert_eq!(none["on_fail"], "explain");

    let (status, r) = call(
        &h.app,
        "POST",
        "/v1/projects/widget/selection/resolve",
        Some(
            json!({"kind": "task", "profile": "fast", "context": ["README.md"], "effort": "high"}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(
        (&r["profile"], &r["profile_origin"]),
        (&json!("fast"), &json!("project"))
    );
    assert_eq!(r["model"], "haiku");
    assert_eq!(r["effort"], "high");
    assert_eq!(r["permission_mode"], "plan");
    assert_eq!(r["persona"], ".claude/agents/terse.md");
    let context = r["context"].as_array().unwrap();
    assert!(
        context
            .iter()
            .any(|c| c["path"] == "README.md" && c["origin"] == "flag")
    );
    assert!(
        context
            .iter()
            .any(|c| c["path"] == "docs/arch.md" && c["origin"] == "profile:fast")
    );
    assert_eq!(r["rebuild_after_fix"], false);

    let (status, _) = call(
        &h.app,
        "POST",
        "/v1/projects/widget/selection/resolve",
        Some(json!({"kind": "chat"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &h.app,
        "POST",
        "/v1/projects/widget/selection/resolve",
        Some(json!({"kind": "task", "profile": "ghost"})),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

mod project_views {
    use vett_core::project_view::{
        ContentKind, FieldDef, FieldKind, FieldValue, ProjectSnapshot, SortDirection, SortField,
        ViewLayout,
    };
    use vett_testkit::builders::{project_entry, view};

    use super::*;

    async fn world() -> Harness {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.forge.link_board("acme/widget", 7, "Roadmap");
        let mut bugs = view(1, "Bugs", ViewLayout::Table, Some("label:bug"));
        bugs.sort = vec![SortField {
            field: "Priority".into(),
            direction: SortDirection::Asc,
        }];
        h.forge.add_views(
            "acme/widget",
            7,
            vec![bugs, view(2, "Kanban", ViewLayout::Board, None)],
        );
        let mut one = project_entry("acme/widget", ContentKind::Issue, 1);
        one.labels = vec!["bug".into()];
        one.fields.insert(
            "Priority".into(),
            FieldValue::SingleSelect {
                name: "P1".into(),
                color: "RED".into(),
            },
        );
        let mut two = project_entry("acme/widget", ContentKind::Issue, 2);
        two.labels = vec!["bug".into()];
        two.fields.insert(
            "Priority".into(),
            FieldValue::SingleSelect {
                name: "P0".into(),
                color: "RED".into(),
            },
        );
        h.forge.set_snapshot(
            "acme/widget",
            ProjectSnapshot {
                number: 7,
                title: "Roadmap".into(),
                fields: vec![FieldDef {
                    name: "Priority".into(),
                    kind: FieldKind::SingleSelect {
                        options: vec!["P0".into(), "P1".into()],
                    },
                }],
                entries: vec![one, two],
            },
        );
        h
    }

    #[tokio::test]
    async fn lists_only_table_views() {
        let h = world().await;
        let (status, body) = call(&h.app, "GET", "/v1/forge/project-views", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["items"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["repo"], "acme/widget");
        assert_eq!(body["items"][0]["board"], 7);
        assert_eq!(body["items"][0]["title"], "Roadmap");
        assert_eq!(body["items"][0]["views"].as_array().unwrap().len(), 1);
        assert_eq!(body["items"][0]["views"][0]["name"], "Bugs");
        assert_eq!(body["items"][0]["views"][0]["filter"], "label:bug");
        assert_eq!(body["warnings"], json!([]));
    }

    #[tokio::test]
    async fn view_items_route() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/project-views/items?repo=acme%2Fwidget&board=7&view=1",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let numbers: Vec<u64> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["number"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, [2, 1]);
        assert_eq!(body["items"][0]["state"], "open");
        assert!(body.get("skipped_terms").is_none(), "{body}");
        assert_eq!(h.forge.snapshot_filters(), [Some("label:bug".to_string())]);
    }

    #[tokio::test]
    async fn unregistered_repo_is_not_found() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/project-views/items?repo=nope%2Fx&board=7&view=1",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn unknown_view_is_not_found() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/project-views/items?repo=acme%2Fwidget&board=7&view=99",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
}

/// A project with a main checkout, a task worktree and a stray one, on real directories
/// (a worktree's existence is checked on disk).
async fn worktree_fixture(h: &Harness) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let root = base.join("widget");
    let stray = base.join("stray");
    for d in [&root, &stray] {
        std::fs::create_dir_all(d).unwrap();
    }
    let root_s = root.display().to_string();
    h.register(&root_s, "acme/widget").await;
    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "project": "widget", "name": "fix login" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    let task_path = std::path::PathBuf::from(task["worktree"].as_str().unwrap());
    std::fs::create_dir_all(&task_path).unwrap();
    h.vcs.set_worktrees(
        &root_s,
        vec![
            worktree(&root_s, Some("main")),
            worktree(&task_path.display().to_string(), Some("fix/login")),
            worktree(&stray.display().to_string(), Some("stray")),
            worktree(&base.join("gone").display().to_string(), Some("gone")),
        ],
    );
    (dir, task_path)
}

#[tokio::test]
async fn the_worktree_map_lists_rows_with_kinds_and_agents() {
    let h = harness();
    let (dir, task_path) = worktree_fixture(&h).await;
    h.processes.set_agents(vec![vett_core::agent::AgentProcess {
        pid: 42,
        parent: None,
        started: "2026-12-04T10:00:00Z".parse().unwrap(),
        cwd: task_path.join("src"),
        vett_task: Some("fix-login".into()),
        launcher: "claude".into(),
        status: None,
    }]);
    h.vcs
        .set_dirty(&dir.path().join("stray").display().to_string());

    let (status, body) = call(&h.app, "GET", "/v1/worktrees/map", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = body["items"].as_array().unwrap();
    let kinds: Vec<&str> = rows.iter().map(|r| r["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["main", "task", "other", "other"]);
    assert_eq!(rows[1]["task"], "fix-login");
    assert_eq!(rows[1]["agents"][0]["pid"], 42);
    assert_eq!(rows[1]["agents"][0]["vett_task"], "fix-login");
    assert_eq!(rows[0]["agents"], json!([]));
    assert_eq!(rows[2]["dirty"], true);
    assert_eq!(rows[3]["missing"], true);
    assert!(body.get("agents_error").is_none());

    h.processes.fail(PortError::internal("no /proc"));
    let (_, body) = call(&h.app, "GET", "/v1/worktrees/map", None).await;
    assert_eq!(body["agents_error"]["message"], "no /proc");
    assert_eq!(body["items"][0]["agents"], Value::Null);
}

#[tokio::test]
async fn pruning_removes_idle_worktrees_and_reports_the_rest() {
    let h = harness();
    let (dir, task_path) = worktree_fixture(&h).await;
    let stray = dir.path().join("stray").display().to_string();
    h.vcs.set_dirty(&stray);
    h.processes.set_agents(vec![vett_core::agent::AgentProcess {
        pid: 1,
        parent: None,
        started: "2026-12-04T10:00:00Z".parse().unwrap(),
        cwd: task_path.clone(),
        vett_task: None,
        launcher: "claude".into(),
        status: None,
    }]);

    let (status, body) = call(
        &h.app,
        "POST",
        "/v1/worktrees/prune",
        Some(json!({ "dry_run": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["removed"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(body["skipped"][0]["path"], stray);
    assert_eq!(body["skipped"][0]["reason"], "local changes");

    let (_, body) = call(
        &h.app,
        "POST",
        "/v1/worktrees/prune",
        Some(json!({ "force": true })),
    )
    .await;
    assert_eq!(body["removed"].as_array().unwrap().len(), 2, "{body}");
    let (_, map) = call(&h.app, "GET", "/v1/worktrees/map", None).await;
    assert_eq!(
        map["items"].as_array().unwrap().len(),
        2,
        "main and the busy task"
    );
}

#[tokio::test]
async fn worktree_gc_follows_the_policy_and_du_measures() {
    let h = harness();
    let (_dir, task_path) = worktree_fixture(&h).await;
    let target = task_path.join("target");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("CACHEDIR.TAG"), "Signature").unwrap();
    std::fs::write(target.join("big"), vec![0u8; 32 * 1024]).unwrap();

    let (status, du) = call(&h.app, "GET", "/v1/worktrees/du", None).await;
    assert_eq!(status, StatusCode::OK, "{du}");
    let row = du["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == "fix-login")
        .unwrap();
    assert!(row["build_bytes"].as_u64().unwrap() >= 32 * 1024, "{du}");
    assert!(row["total_bytes"].as_u64().unwrap() >= row["build_bytes"].as_u64().unwrap());

    // Off by default.
    let (_, off) = call(
        &h.app,
        "POST",
        "/v1/worktrees/gc",
        Some(json!({ "dry_run": true })),
    )
    .await;
    assert_eq!(off["actions"], json!([]), "{off}");

    for key in [
        "worktree.gc.remove_after_days",
        "worktree.gc.clean_build_after_days",
    ] {
        let (code, set) = call(
            &h.app,
            "PUT",
            &format!("/v1/settings/{key}"),
            Some(json!({ "value": 7 })),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{set}");
    }
    h.clock.advance_secs(10 * 86_400);
    let (status, dry) = call(
        &h.app,
        "POST",
        "/v1/worktrees/gc",
        Some(json!({ "dry_run": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{dry}");
    // The task is still open: only its build output goes.
    assert_eq!(dry["actions"].as_array().unwrap().len(), 1, "{dry}");
    assert_eq!(dry["actions"][0]["action"], "clean_build");
    assert_eq!(dry["actions"][0]["task"], "fix-login");
    assert!(target.exists());

    let (_, done) = call(&h.app, "POST", "/v1/worktrees/gc", Some(json!({}))).await;
    assert_eq!(done["actions"][0]["action"], "clean_build", "{done}");
    assert!(!target.exists());
    assert!(task_path.exists());
}

#[tokio::test]
async fn worktree_suggested_prune_and_task_sync_cache_work_offline() {
    let h = harness();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("src/widget");
    std::fs::create_dir_all(&root).unwrap();
    h.vcs.add_repo(
        &root.display().to_string(),
        repo_info(&root.display().to_string(), Some("acme/widget")),
    );
    let (_, project) = call(
        &h.app,
        "POST",
        "/v1/projects",
        Some(json!({ "path": root })),
    )
    .await;
    let project_id = project["id"].as_str().unwrap();

    // Create a task via the API.
    let wt_path = h.state.paths.managed_worktrees().join("widget/fix-it");
    std::fs::create_dir_all(&wt_path).unwrap();
    let (code, created) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "project": project_id, "name": "Fix it" })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{created}");
    let branch = created["branch"].as_str().unwrap().to_string();
    let wt_str = created["worktree"].as_str().unwrap().to_string();

    h.vcs.set_worktrees(
        &root.display().to_string(),
        vec![
            worktree(&root.display().to_string(), Some("main")),
            worktree(&wt_str, Some(&branch)),
        ],
    );

    // Sync PRs caches the merged PR locally and transitions the task to done.
    let mut merged_pr = pr(
        "acme/widget",
        42,
        "me",
        ItemState::Merged,
        "2026-12-01T00:00:00Z",
    );
    merged_pr.head_ref = branch.clone();
    h.forge.add_pr(merged_pr);
    let (code, sync) = call(&h.app, "POST", "/v1/tasks/sync-prs", None).await;
    assert_eq!(code, StatusCode::OK, "{sync}");
    assert_eq!(sync["moved"].as_array().unwrap().len(), 1, "{sync}");

    // Worktrees map shows `removable` from offline cache/DB without calling forge.
    let (code, map) = call(&h.app, "GET", "/v1/worktrees/map", None).await;
    assert_eq!(code, StatusCode::OK, "{map}");
    let wt_row = map["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == wt_str)
        .unwrap();
    assert_eq!(wt_row["suggestion"], "removable", "{wt_row}");
    assert_eq!(wt_row["suggestion_reason"], "PR #42 merged", "{wt_row}");
    assert_eq!(wt_row["pr_number"], 42, "{wt_row}");

    // Dry-run suggested prune matches the map.
    let (code, dry) = call(
        &h.app,
        "POST",
        "/v1/worktrees/prune",
        Some(json!({ "suggested": true, "dry_run": true })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{dry}");
    assert_eq!(dry["removed"], json!([wt_str]), "{dry}");

    // Real suggested prune with delete_branch removes it and deletes its branch.
    let (code, done) = call(
        &h.app,
        "POST",
        "/v1/worktrees/prune",
        Some(json!({ "suggested": true, "delete_branch": true })),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{done}");
    assert_eq!(done["removed"], json!([wt_str]), "{done}");
    assert_eq!(done["branches_deleted"], json!([branch]), "{done}");
}

#[tokio::test]
async fn local_repo_without_origin_registers_and_uses_offline_endpoints() {
    let h = harness();
    h.vcs
        .add_repo("/src/local-init", repo_info("/src/local-init", None));
    let (status, project) = call(
        &h.app,
        "POST",
        "/v1/projects",
        Some(json!({ "path": "/src/local-init" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{project}");
    assert_eq!(project["repo"], "");
    assert_eq!(project["name"], "local-init");

    // Non-PR endpoints work with local-only project registered.
    let (status, prs) = call(&h.app, "GET", "/v1/forge/prs", None).await;
    assert_eq!(status, StatusCode::OK, "{prs}");
    assert_eq!(prs["items"].as_array().unwrap().len(), 0);

    let (status, costs) = call(&h.app, "GET", "/v1/costs/summary", None).await;
    assert_eq!(status, StatusCode::OK, "{costs}");
}

#[tokio::test]
async fn forge_prs_and_reviews_support_projects_limit_offset_and_streaming() {
    let h = harness();
    let p_w = h.register("/src/widget", "acme/widget").await;
    let p_g = h.register("/src/gadget", "acme/gadget").await;
    let p_m = h.register("/src/extra", "acme/extra").await;

    let mut pr1 = pr(
        "acme/widget",
        1,
        "octocat",
        ItemState::Open,
        "2026-11-20T00:00:00Z",
    );
    pr1.mergeable = vett_core::forge::MergeState::Conflicting;
    h.forge.add_pr(pr1);
    h.forge.add_pr(pr(
        "acme/widget",
        2,
        "octocat",
        ItemState::Open,
        "2026-11-21T00:00:00Z",
    ));
    h.forge.add_pr(pr(
        "acme/gadget",
        3,
        "octocat",
        ItemState::Open,
        "2026-11-22T00:00:00Z",
    ));
    h.forge.add_pr(pr(
        "acme/extra",
        4,
        "octocat",
        ItemState::Open,
        "2026-11-23T00:00:00Z",
    ));

    // Pagination + multi-project filter (`projects=widget,gadget`, limit=2, offset=1).
    let ids = format!(
        "{},{}",
        p_w["id"].as_str().unwrap(),
        p_g["id"].as_str().unwrap()
    );
    let (status, page) = call(
        &h.app,
        "GET",
        &format!("/v1/forge/prs?projects={ids}&limit=2&offset=1"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{page}");
    assert_eq!(items[0]["number"], 2);
    assert_eq!(items[1]["number"], 1);
    assert_eq!(items[1]["mergeable"], "conflicting");

    // SSE stream emits Batch frames per repo and finishes with Done.
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/forge/prs/stream?projects={ids}&limit=2"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "text/event-stream");
    let sse_text = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_text.contains("acme/widget"), "{sse_text}");
    assert!(sse_text.contains("acme/gadget"), "{sse_text}");
    assert!(!sse_text.contains("acme/extra"), "{sse_text}");
    // Every repository sent all it has (3 items over limit 2 is the client's to trim), so
    // nothing more is left to fetch.
    assert!(sse_text.contains("\"has_more\":false"), "{sse_text}");
    let _ = p_m;
}

#[tokio::test]
async fn review_requests_stream_filters_focused_projects() {
    let h = harness();
    let p_w = h.register("/src/widget", "acme/widget").await;
    let _p_m = h.register("/src/extra", "acme/extra").await;

    h.forge
        .add_review_request(review_request("acme/widget", 10, "2026-11-20T00:00:00Z"));
    h.forge
        .add_review_request(review_request("acme/extra", 11, "2026-11-21T00:00:00Z"));
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/v1/reviews/requests/stream?projects={}&limit=5",
                    p_w["id"].as_str().unwrap()
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let req_sse = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(req_sse.contains("acme/widget"), "{req_sse}");
    assert!(!req_sse.contains("acme/extra"), "{req_sse}");
    assert!(req_sse.contains("\"has_more\":false"), "{req_sse}");
}

async fn requests_stream_text(h: &Harness, query: &str) -> String {
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/reviews/requests/stream?{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn review_requests_stream_has_more_only_when_a_repo_was_cut_off() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    for n in 1..=21_u64 {
        h.forge.add_review_request(review_request(
            "acme/widget",
            n,
            &format!("2026-11-20T00:{n:02}:00Z"),
        ));
    }
    // Wave 1 sends 20, wave 2 resends all 21: 41 items sent, yet nothing is missing.
    let all = requests_stream_text(&h, "limit=30").await;
    assert!(all.contains("\"has_more\":false"), "{all}");
    // 21 requests over a limit of 20: the repository is truncated.
    let cut = requests_stream_text(&h, "limit=20").await;
    assert!(cut.contains("\"has_more\":true"), "{cut}");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn listings_narrow_to_one_or_several_projects_and_refuse_unknown_ones() {
    let h = harness();
    let mut ids = Vec::new();
    for name in ["widget", "gadget", "extra"] {
        let root = format!("/src/{name}");
        let project = h.register(&root, &format!("acme/{name}")).await;
        ids.push(project["id"].as_str().unwrap().to_string());
        h.vcs
            .set_worktrees(&root, vec![worktree(&root, Some("main"))]);
        h.forge.add_issue(vett_testkit::builders::issue(
            &format!("acme/{name}"),
            1,
            &[],
            ItemState::Open,
            "2026-11-20T00:00:00Z",
        ));
        h.forge.add_milestone(vett_testkit::builders::milestone(
            &format!("acme/{name}"),
            1,
            "v1",
        ));
        let usage = vett_core::cost::AgentUsage {
            model: Some("opus".into()),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            cost_micros: 1_000_000,
        };
        h.state
            .costs
            .record(
                Some(ids.last().unwrap().parse().unwrap()),
                vett_core::settings::AgentClass::Review,
                "r",
                &usage,
            )
            .await
            .unwrap();
    }
    let repos = |body: &Value| -> Vec<String> {
        let mut repos: Vec<String> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["repo"].as_str().unwrap_or_default().to_string())
            .collect();
        repos.sort();
        repos
    };
    let one = ids[0].clone();
    let two = format!("{},{}", ids[0], ids[1]);
    for (filter, want, usd) in [
        (one.as_str(), vec!["acme/widget"], 1.0),
        (two.as_str(), vec!["acme/gadget", "acme/widget"], 2.0),
    ] {
        for uri in ["/v1/forge/issues", "/v1/forge/milestones"] {
            let (status, body) =
                call(&h.app, "GET", &format!("{uri}?projects={filter}"), None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(repos(&body), want, "{uri}: {body}");
        }
        for uri in ["/v1/worktrees", "/v1/worktrees/map"] {
            let (status, body) =
                call(&h.app, "GET", &format!("{uri}?projects={filter}"), None).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(
                body["items"].as_array().unwrap().len(),
                want.len(),
                "{uri}: {body}"
            );
        }
        let (status, body) =
            call(&h.app, "GET", &format!("/v1/costs?projects={filter}"), None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"]["cost_usd"], json!(usd), "{body}");
        let (status, body) = call(
            &h.app,
            "GET",
            &format!("/v1/costs/summary?projects={filter}"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["today_total"]["cost_usd"], json!(usd), "{body}");
    }
    // Names and `owner/name` work too, and no filter means every project.
    let (_, body) = call(
        &h.app,
        "GET",
        "/v1/forge/issues?projects=widget,acme%2Fgadget",
        None,
    )
    .await;
    assert_eq!(repos(&body), ["acme/gadget", "acme/widget"], "{body}");
    let (_, body) = call(&h.app, "GET", "/v1/costs", None).await;
    assert_eq!(body["total"]["cost_usd"], json!(3.0), "{body}");
    // An unknown project is not found, wherever it is given.
    for uri in [
        "/v1/forge/issues",
        "/v1/forge/milestones",
        "/v1/worktrees",
        "/v1/worktrees/map",
        "/v1/costs",
        "/v1/costs/summary",
    ] {
        let (status, body) =
            call(&h.app, "GET", &format!("{uri}?projects=widget,nope"), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}: {body}");
    }
}

#[tokio::test]
async fn a_task_from_an_issue_carries_it_into_its_launch_plan() {
    let h = harness();
    launchable(&h).await;
    let mut issue = vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        42,
        "2026-11-01T00:00:00Z",
    );
    issue.title = "Login fails on Safari".into();
    issue.body = "Steps: open the page.".into();
    h.forge.add_item(issue);
    h.forge.add_issue_comment(
        "acme/widget",
        42,
        vett_core::forge::IssueComment {
            author: "maria".into(),
            body: "Also on iOS.".into(),
        },
    );

    let (status, task) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "", "project": "widget", "issue": 42 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["slug"], "login-fails-on-safari");
    assert_eq!(task["branch"], "feat/login-fails-on-safari");
    assert_eq!(task["issue"], 42);

    let (status, plan) = call(
        &h.app,
        "POST",
        "/v1/tasks/login-fails-on-safari/launch-plan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let text = plan["issue"].as_str().unwrap();
    assert!(text.contains("Login fails on Safari"), "{text}");
    assert!(text.contains("Also on iOS."), "{text}");

    // A task without an issue has none; an unknown issue creates nothing.
    let (_, no_issue) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/launch-plan",
        Some(json!({})),
    )
    .await;
    assert_eq!(no_issue["issue"], Value::Null, "{no_issue}");
    assert!(no_issue.get("warnings").is_none() || no_issue["warnings"] == json!([]));
    let (status, missing) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "", "project": "widget", "issue": 9 })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
}

#[tokio::test]
async fn an_unreadable_issue_warns_but_still_plans_the_launch() {
    let h = harness();
    launchable(&h).await;
    h.forge.add_item(vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        42,
        "2026-11-01T00:00:00Z",
    ));
    let (status, _) = call(
        &h.app,
        "POST",
        "/v1/tasks",
        Some(json!({ "name": "safari", "project": "widget", "issue": 42 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    h.forge.fail_repo(
        "acme/widget",
        vett_core::error::PortError::internal("gh is down"),
    );
    let (status, plan) = call(
        &h.app,
        "POST",
        "/v1/tasks/safari/launch-plan",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["issue"], Value::Null);
    let warning = plan["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains("#42") && warning.contains("gh is down"),
        "{warning}"
    );
}

mod milestone_management {
    use vett_core::forge::{ItemKind, MilestoneState};
    use vett_testkit::builders::{forge_item, milestone};
    use vett_testkit::fakes::ForgeEdit;

    use super::*;

    async fn world() -> Harness {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
        h.forge.add_milestone(milestone("acme/widget", 2, "v0.5.0"));
        let mut open = forge_item("acme/widget", ItemKind::Issue, 10, "2026-12-01T00:00:00Z");
        open.milestone = Some("v0.4.0".into());
        open.labels = vec!["P1".into()];
        h.forge.add_item(open);
        let mut pr = forge_item("acme/widget", ItemKind::Pr, 11, "2026-12-01T00:00:00Z");
        pr.milestone = Some("v0.4.0".into());
        h.forge.add_item(pr);
        let mut done = forge_item("acme/widget", ItemKind::Issue, 12, "2026-12-01T00:00:00Z");
        done.milestone = Some("v0.4.0".into());
        done.state = ItemState::Closed;
        h.forge.add_item(done);
        h
    }

    #[tokio::test]
    async fn create_and_edit_a_milestone() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/create",
            Some(
                json!({"repo": "acme/widget", "title": "v0.6.0", "due_on": "2027-01-31T12:00:00Z"}),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["title"], "v0.6.0");
        assert_eq!(body["number"], 3);
        assert_eq!(body["due_on"], "2027-01-31T12:00:00Z");
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/edit",
            Some(json!({"repo": "acme/widget", "milestone": "v0.6.0", "description": "polish", "clear_due": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["description"], "polish");
        assert_eq!(body["due_on"], Value::Null);
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/create",
            Some(json!({"repo": "acme/widget", "title": "v0.6.0"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }

    #[tokio::test]
    async fn semver_titles_are_checked_when_the_setting_is_on() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "PUT",
            "/v1/settings/milestones.semver",
            Some(json!({"value": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/create",
            Some(json!({"repo": "acme/widget", "title": "someday"})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }

    #[tokio::test]
    async fn show_lists_open_items_and_high_priority_count() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/milestones/show?repo=acme%2Fwidget&milestone=v0.4.0",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["milestone"]["number"], 1);
        assert_eq!(body["open_items"].as_array().unwrap().len(), 2);
        assert_eq!(body["open_high_priority"], 1);
    }

    #[tokio::test]
    async fn next_proposes_a_version() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/milestones/next?repo=acme%2Fwidget&bump=patch",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"repo": "acme/widget", "version": "v0.5.1"}));
    }

    #[tokio::test]
    async fn close_refuses_with_open_items_then_rolls_them() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/close",
            Some(json!({"repo": "acme/widget", "milestone": "v0.4.0"})),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/close",
            Some(json!({"repo": "acme/widget", "milestone": "v0.4.0", "roll_to": "v0.5.0"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["milestone"]["state"], "closed");
        assert_eq!(body["rolled"]["items"].as_array().unwrap().len(), 2);
        assert_eq!(h.forge.edits().len(), 2);
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/reopen",
            Some(json!({"repo": "acme/widget", "milestone": "v0.4.0"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], "open");
    }

    #[tokio::test]
    async fn roll_dry_run_then_only_the_confirmed_items() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/roll",
            Some(json!({"repo": "acme/widget", "from": "v0.4.0", "to": "v0.5.0", "dry_run": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["applied"], false);
        assert_eq!(body["items"].as_array().unwrap().len(), 2);
        assert_eq!(h.forge.edits(), []);
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/roll",
            Some(json!({"repo": "acme/widget", "from": "v0.4.0", "to": "v0.5.0", "only": [11]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["applied"], true);
        assert_eq!(
            h.forge.edits(),
            vec![ForgeEdit::Milestone {
                repo: "acme/widget".parse().unwrap(),
                kind: ItemKind::Pr,
                number: 11,
                milestone: Some("v0.5.0".into()),
            }]
        );
    }

    #[tokio::test]
    async fn delete_a_milestone() {
        let h = world().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/milestones/delete",
            Some(json!({"repo": "acme/widget", "milestone": "#2"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["title"], "v0.5.0");
        assert!(h.forge.milestones().iter().all(|m| m.number != 2));
        assert!(
            h.forge
                .milestones()
                .iter()
                .all(|m| m.state == MilestoneState::Open)
        );
    }
}

fn gh_limits(rest: u64, graphql: u64) -> vett_core::ratelimit::RateLimits {
    let resets_at: vett_core::Timestamp = "2100-01-01T00:00:00Z".parse().unwrap();
    let budget = |remaining| vett_core::ratelimit::Budget {
        limit: 5000,
        remaining,
        used: 5000 - remaining,
        reset: resets_at,
    };
    vett_core::ratelimit::RateLimits {
        rest: budget(rest),
        graphql: budget(graphql),
        fetched_at: "2026-12-09T00:00:00Z".parse().unwrap(),
    }
}

#[tokio::test]
async fn github_limits_report_both_budgets_and_the_rest_fallback() {
    let h = harness();
    // Unreadable limits: status still answers, without them.
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status["github"], Value::Null);

    h.forge.set_rate_limits(gh_limits(4200, 0));
    let (code, limits) = call(&h.app, "GET", "/v1/github/limits?fresh=true", None).await;
    assert_eq!(code, StatusCode::OK, "{limits}");
    assert_eq!(limits["rest"]["remaining"], 4200);
    assert_eq!(limits["rest"]["low"], false);
    assert_eq!(limits["graphql"]["remaining"], 0);
    assert_eq!(limits["graphql"]["low"], true);
    assert_eq!(limits["graphql"]["reset"], "2100-01-01T00:00:00Z");
    assert_eq!(limits["reads_via"], "rest");
    let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status["github"]["reads_via"], "rest");

    // A higher floor makes REST low too: reads stay on GraphQL, both low.
    let (code, _) = call(
        &h.app,
        "PUT",
        "/v1/settings/github.floor_pct",
        Some(json!({ "value": 90 })),
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let (_, limits) = call(&h.app, "GET", "/v1/github/limits", None).await;
    assert_eq!(limits["rest"]["low"], true);
    assert_eq!(limits["reads_via"], "graphql");
}

#[tokio::test]
async fn github_poll_delay_backs_off_as_the_budget_drops() {
    use std::time::Duration;
    let h = harness();
    let base = Duration::from_secs(300);
    assert_eq!(
        h.state.github_poll_delay(base).await,
        base,
        "unknown limits"
    );
    h.forge.set_rate_limits(gh_limits(5000, 2000));
    assert_eq!(h.state.github_poll_delay(base).await, base * 2);
    h.forge.set_rate_limits(gh_limits(800, 800));
    assert_eq!(h.state.github_poll_delay(base).await, base * 4);
    // Both below the floor: wait for the reset.
    h.forge.set_rate_limits(gh_limits(0, 0));
    assert!(h.state.github_poll_delay(base).await > Duration::from_secs(3600));
}

mod issue_graph {
    use vett_core::issue_graph::{GraphIssue, IssueKey};

    use super::*;

    fn gi(n: u64, blocked_by: &[u64]) -> GraphIssue {
        let repo: vett_core::project::RepoSlug = "acme/widget".parse().unwrap();
        GraphIssue {
            stub: false,
            author: "ann".into(),
            milestone: Some("v1".into()),
            blocked_by: blocked_by
                .iter()
                .map(|b| IssueKey::new(repo.clone(), *b))
                .collect(),
            ..GraphIssue::stub(
                IssueKey::new(repo.clone(), n),
                format!("Issue {n}"),
                ItemState::Open,
                format!("https://github.com/acme/widget/issues/{n}"),
            )
        }
    }

    /// 1 ← 2 ← 3 (chain), 4 alone and assigned to octocat, 5 blocked by closed 6.
    async fn seeded() -> Harness {
        let h = harness();
        h.register("/src/widget", "acme/widget").await;
        h.forge.add_graph_issue(gi(1, &[]));
        h.forge.add_graph_issue(gi(2, &[1]));
        h.forge.add_graph_issue(gi(3, &[2]));
        h.forge.add_graph_issue(GraphIssue {
            assignees: vec!["octocat".into()],
            ..gi(4, &[])
        });
        h.forge.add_graph_issue(gi(5, &[6]));
        let mut six = gi(6, &[]);
        six.state = ItemState::Closed;
        six.stub = true;
        h.forge.add_graph_issue(six);
        h
    }

    #[tokio::test]
    async fn the_graph_has_ready_blocked_and_the_critical_path() {
        let h = seeded().await;
        let (status, body) = call(&h.app, "GET", "/v1forge/issues/graph", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) = call(&h.app, "GET", "/v1/forge/issues/graph", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let keys = |v: &Value| -> Vec<String> {
            v.as_array()
                .unwrap()
                .iter()
                .map(|k| {
                    k.as_str()
                        .unwrap()
                        .trim_start_matches("acme/widget")
                        .to_string()
                })
                .collect()
        };
        assert_eq!(keys(&body["ready"]), ["#1", "#4", "#5"]);
        assert_eq!(body["blocked"][0]["key"], "acme/widget#2");
        assert_eq!(body["blocked"][0]["by"], json!(["acme/widget#1"]));
        assert_eq!(body["critical_paths"][0]["milestone"], "v1");
        assert_eq!(keys(&body["critical_paths"][0]["path"]), ["#1", "#2", "#3"]);
        let nodes: Vec<(u64, &str)> = body["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (n["number"].as_u64().unwrap(), n["status"].as_str().unwrap()))
            .collect();
        assert_eq!(
            nodes,
            [
                (1, "ready"),
                (2, "blocked"),
                (3, "blocked"),
                (4, "ready"),
                (5, "ready"),
                (6, "done")
            ]
        );
    }

    #[tokio::test]
    async fn filters_root_and_me() {
        let h = seeded().await;
        let (_, body) = call(&h.app, "GET", "/v1/forge/issues/graph?assignee=%40me", None).await;
        assert_eq!(body["nodes"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(body["nodes"][0]["number"], 4);
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/issues/graph?projects=acme%2Fwidget&root=2",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let numbers: Vec<u64> = body["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["number"].as_u64().unwrap())
            .collect();
        assert_eq!(numbers, [1, 2, 3]);
        let (status, body) = call(&h.app, "GET", "/v1/forge/issues/graph?root=2", None).await;
        assert_eq!(status, StatusCode::OK, "one repository registered: {body}");
        h.register("/src/gadget", "acme/gadget").await;
        let (status, body) = call(&h.app, "GET", "/v1/forge/issues/graph?root=2", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let (status, body) = call(
            &h.app,
            "GET",
            "/v1/forge/issues/graph?root=acme%2Fwidget%2399",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }

    #[tokio::test]
    async fn the_fetch_is_cached_until_refresh_or_a_link_changes() {
        let h = seeded().await;
        call(&h.app, "GET", "/v1/forge/issues/graph", None).await;
        call(&h.app, "GET", "/v1/forge/issues/graph?milestone=v1", None).await;
        assert_eq!(h.forge.graph_calls(), 1);
        call(&h.app, "GET", "/v1/forge/issues/graph?refresh=true", None).await;
        assert_eq!(h.forge.graph_calls(), 2);
        // Closed issues are not in the open fetch.
        call(&h.app, "GET", "/v1/forge/issues/graph?state=all", None).await;
        assert_eq!(h.forge.graph_calls(), 3);
        call(&h.app, "GET", "/v1/forge/issues/graph?state=open", None).await;
        assert_eq!(
            h.forge.graph_calls(),
            3,
            "the full fetch serves open requests"
        );
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/3/blocked-by",
            Some(json!({"by": 4, "blocked": true})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        call(&h.app, "GET", "/v1/forge/issues/graph", None).await;
        assert_eq!(h.forge.graph_calls(), 4);
    }

    #[tokio::test]
    async fn comments_and_assignees_go_to_registered_repositories_only() {
        let h = seeded().await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/5/comment",
            Some(json!({"body": "graph"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body["url"].as_str().unwrap().contains("issuecomment"),
            "{body}"
        );
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/5/comment",
            Some(json!({"body": "  "})),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/other/5/comment",
            Some(json!({"body": "x"})),
        )
        .await;
        assert!(status.is_client_error(), "{status}");
        assert_eq!(h.forge.comments().len(), 1);

        call(&h.app, "GET", "/v1/forge/issues/graph", None).await;
        let (status, body) = call(
            &h.app,
            "POST",
            "/v1/forge/items/acme/widget/2/assignees",
            Some(json!({"add": ["bob"]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            (body["change"].as_str(), &body["add"]),
            (Some("assignees"), &json!(["bob"])),
            "{body}"
        );
        assert_eq!(h.forge.assigned()[0].2, ["bob"]);
        call(&h.app, "GET", "/v1/forge/issues/graph", None).await;
        assert_eq!(
            h.forge.graph_calls(),
            2,
            "assigning clears the cached graph"
        );
    }

    #[tokio::test]
    async fn the_plan_splits_open_work_into_lanes() {
        let h = seeded().await;
        let (status, body) = call(&h.app, "GET", "/v1/forge/issues/plan?devs=2", None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["lanes"][0]["name"], "octocat");
        assert_eq!(body["lanes"][1]["name"], "lane 2");
        assert_eq!(body["waves"], 3);
        assert_eq!(body["items"].as_array().unwrap().len(), 5);
        let loads: Vec<u64> = body["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["load"].as_u64().unwrap())
            .collect();
        assert!(
            loads.iter().max().unwrap() - loads.iter().min().unwrap() <= 1,
            "{loads:?}"
        );
        let (status, _) = call(&h.app, "GET", "/v1/forge/issues/plan?devs=0", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
}

mod updates {
    use super::*;

    #[tokio::test]
    async fn a_check_finds_a_release_and_status_hints_it() {
        let h = harness();
        let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
        assert_eq!(status["update"], Value::Null);
        h.releases.set(&["v0.1.0", "v99.0.0"]);
        let (code, body) = call(&h.app, "POST", "/v1/update/check", None).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["available"]["latest"], "99.0.0");
        assert_eq!(body["auto"], "notify");
        assert_eq!(body["checks"], true);
        let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
        assert_eq!(status["update"]["tag"], "v99.0.0");
        let events = h.state.events.since(0, 100).await.unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.kind.as_str() == "vett.update_available")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn an_install_restarts_the_daemon_only_once_idle() {
        let h = harness();
        // A build is running: the restart waits.
        let (code, build) = call(&h.app, "POST", "/v1/builds", Some(submit("make a"))).await;
        assert_eq!(code, StatusCode::OK, "{build}");
        wait_for_state(&h.app, build["id"].as_str().unwrap(), "running").await;
        let (code, body) = call(
            &h.app,
            "POST",
            "/v1/update/installed",
            Some(json!({"from": "0.4.0", "to": "99.0.0"})),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["restarting_now"], false, "{body}");
        assert!(
            body["waiting_for"].as_str().unwrap().contains("build"),
            "{body}"
        );
        let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
        assert_eq!(status["restart_pending"], true);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!h.state.is_shutting_down());
        assert!(!h.state.restarting());

        h.runner
            .finish("make a", vett_core::build::BuildOutcome::Exited(0));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !h.state.is_shutting_down() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(h.state.is_shutting_down());
        assert!(h.state.restarting());
        let events = h.state.events.since(0, 100).await.unwrap();
        let updated: Vec<_> = events
            .iter()
            .filter(|e| e.kind.as_str() == "vett.updated")
            .collect();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].payload["to"], "99.0.0");
    }

    #[tokio::test]
    async fn an_older_vett_does_not_take_over_on_its_own() {
        let h = harness();
        let (code, body) = call(
            &h.app,
            "POST",
            "/v1/update/installed",
            Some(json!({"from": "0.4.0", "to": "0.3.1", "rolled_back": true})),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["manual"], true, "{body}");
        assert_eq!(body["restarting_now"], false);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!h.state.is_shutting_down());
        let (_, status) = call(&h.app, "GET", "/v1/status", None).await;
        assert_eq!(status["restart_pending"], false);
    }

    #[tokio::test]
    async fn an_idle_daemon_restarts_at_once() {
        let h = harness();
        let (code, body) = call(
            &h.app,
            "POST",
            "/v1/update/installed",
            Some(json!({"from": "0.4.0", "to": vett_api::VERSION})),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert_eq!(body["restarting_now"], true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !h.state.is_shutting_down() && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(h.state.restarting());
    }
}

#[tokio::test]
async fn focus_groups_are_kept_changed_and_announced() {
    let h = harness();
    h.register("/src/widget", "acme/widget").await;
    h.register("/src/gadget", "acme/gadget").await;
    let mut bus = h.state.bus.subscribe();
    let put = |name: &'static str, body: Value| {
        let app = h.app.clone();
        async move { call(&app, "PUT", &format!("/v1/focus-groups/{name}"), Some(body)).await }
    };
    let all = json!({ "projects": ["gadget", "widget", "WIDGET"] });
    let (s, shop) = put("My%20shop", all).await;
    assert_eq!(s, StatusCode::OK, "{shop}");
    assert_eq!(shop["name"], "My shop");
    assert_eq!(shop["projects"], json!(["gadget", "widget"]));
    assert_eq!(
        bus.recv().await.unwrap().kind.as_str(),
        "focus_groups.changed"
    );

    // Any letter case is the same group; a rename keeps its id and projects.
    let (s, b) = put("MY%20SHOP", json!({ "rename_to": " Store " })).await;
    assert_eq!((s, &b["name"]), (StatusCode::OK, &json!("Store")), "{b}");
    assert_eq!((&b["id"], &b["projects"]), (&shop["id"], &shop["projects"]));
    put("Other", json!({ "projects": ["widget"] })).await;
    let (_, b) = put("other", json!({ "projects": ["gadget"] })).await;
    assert_eq!(b["name"], "Other", "replaced, not renamed");
    assert_eq!(b["projects"], json!(["gadget"]));

    let code = StatusCode::as_u16;
    for (name, body, want) in [
        (
            "Other",
            json!({ "rename_to": "STORE" }),
            StatusCode::CONFLICT,
        ),
        ("None", json!({ "rename_to": "X" }), StatusCode::NOT_FOUND),
        (
            "X",
            json!({ "projects": ["nothing"] }),
            StatusCode::NOT_FOUND,
        ),
        (
            "X",
            json!({ "projects": [] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        ("X", json!({}), StatusCode::UNPROCESSABLE_ENTITY),
        (
            "%20",
            json!({ "projects": ["widget"] }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "Other",
            json!({ "rename_to": "x".repeat(41) }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (s, b) = put(name, body.clone()).await;
        assert_eq!(code(&s), code(&want), "{name} {body}: {b}");
    }

    // A removed project leaves its groups; the emptied one stays.
    let (s, b) = call(&h.app, "DELETE", "/v1/projects/gadget", None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, b) = call(&h.app, "GET", "/v1/focus-groups", None).await;
    let short: Vec<_> = b.as_array().unwrap().iter().collect();
    let short: Vec<_> = short.iter().map(|g| (&g["name"], &g["projects"])).collect();
    let (none, widget) = (json!([]), json!(["widget"]));
    assert_eq!(
        short,
        [(&json!("Other"), &none), (&json!("Store"), &widget)]
    );
    let (s, _) = call(&h.app, "DELETE", "/v1/focus-groups/other", None).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = call(&h.app, "DELETE", "/v1/focus-groups/other", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, b) = call(&h.app, "GET", "/v1/focus-groups", None).await;
    assert_eq!(b.as_array().unwrap().len(), 1);
}

mod workflows {
    use vett_core::ports::Store;

    use super::*;

    fn step(id: &str) -> Value {
        json!({"id": id, "title": "Look", "goal": "look around", "needs": [], "writes": false,
            "kind": "agent"})
    }

    async fn post(h: &Harness, uri: &str, body: Value) -> (StatusCode, Value) {
        call(&h.app, "POST", uri, Some(body)).await
    }

    /// A task of a project that is a real directory: its settings are read from there.
    async fn task() -> (Harness, tempfile::TempDir) {
        let (h, dir) = (harness(), tempfile::tempdir().unwrap());
        let root = dir.path().to_str().unwrap();
        h.register(root, "acme/widget").await;
        let new = json!({"name": "Fix login", "cwd": root});
        let (status, task) = post(&h, "/v1/tasks", new).await;
        assert_eq!(status, StatusCode::OK, "{task}");
        (h, dir)
    }

    /// Waits until a step of `run` runs.
    async fn works(h: &Harness, run: &Value) {
        let uri = format!("/v1/workflow-runs/{}", run["id"].as_str().unwrap());
        for _ in 0..500 {
            if !h.steps.running().is_empty() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("no step runs: {}", call(&h.app, "GET", &uri, None).await.1);
    }

    /// The run once it is in `state`.
    async fn reaches(h: &Harness, id: &str, state: &str) -> Value {
        let uri = format!("/v1/workflow-runs/{id}");
        for _ in 0..500 {
            let (_, run) = call(&h.app, "GET", &uri, None).await;
            if run["state"] == state {
                return run;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("it never was {state}");
    }

    #[tokio::test]
    async fn are_saved_changed_and_deleted() {
        let h = harness();
        let body = json!({"name": "look", "graph": {"nodes": [step("a")]}});
        let (status, saved) = post(&h, "/v1/workflows", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{saved}");
        assert_eq!(saved["graph"]["nodes"][0]["goal"], "look around");
        let (status, _) = post(&h, "/v1/workflows", body).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let bad = json!({"name": "bad", "graph": {"nodes": []}});
        let (status, e) = post(&h, "/v1/workflows", bad).await;
        assert!(status.is_client_error());
        assert!(e["error"]["message"].as_str().unwrap().contains("no steps"));

        let uri = format!("/v1/workflows/{}", saved["id"].as_str().unwrap());
        let changed = json!({"name": "look twice", "graph": {"nodes": [step("a"), step("b")]}});
        let (_, changed) = call(&h.app, "PUT", &uri, Some(changed)).await;
        assert_eq!(changed["name"], "look twice");
        let (_, all) = call(&h.app, "GET", "/v1/workflows", None).await;
        assert_eq!(all, json!([changed]));
        let (_, gone) = call(&h.app, "DELETE", &uri, None).await;
        assert_eq!(gone, changed);
        for (method, uri) in [("GET", uri.as_str()), ("GET", "/v1/workflows/nonsense")] {
            let (status, _) = call(&h.app, method, uri, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn run_only_once_approved_and_are_steered_by_a_person() {
        let (h, _dir) = task().await;
        let new = json!({"graph": {"nodes": [step("a")]}});
        let (status, run) = post(&h, "/v1/tasks/fix-login/workflow-runs", new).await;
        assert_eq!(status, StatusCode::OK, "{run}");
        assert_eq!(
            (&run["state"], &run["task"]),
            (&json!("draft"), &json!("fix-login"))
        );
        assert_eq!(h.steps.started().len(), 0);
        let id = run["id"].as_str().unwrap();
        let uri = format!("/v1/workflow-runs/{id}");
        let edit = json!({"do": "edit", "graph": {"nodes": [step("b")]}});
        let (_, run) = post(&h, &uri, edit).await;
        assert_eq!(run["graph"]["nodes"][0]["id"], "b");
        let (_, run) = post(&h, &uri, json!({"do": "approve", "cost_cap_usd": 5.0})).await;
        assert_eq!(
            (&run["state"], &run["cost_cap_usd"]),
            (&json!("running"), &json!(5.0))
        );
        works(&h, &run).await;
        let (_, now) = call(&h.app, "GET", "/v1/workflow-progress", None).await;
        assert_eq!(
            (&now[0]["run"], &now[0]["task"]),
            (&json!(id), &json!("fix-login"))
        );
        let step = &now[0]["steps"][0];
        assert_eq!(step["live"]["latest"], "> Bash make in s1", "{now}");
        let ask = json!({"status": "blocked", "summary": "", "question": "Where?"});
        h.steps.end("Look", Ok(ask), Some(0.25));
        let run = reaches(&h, id, "waiting").await;
        assert_eq!(run["nodes"]["b"]["reason"], "Where?");
        assert_eq!(run["nodes"]["b"]["attempts"][0]["session"], "s1");
        assert_eq!(run["cost_usd"], 0.25);
        let (_, now) = call(&h.app, "GET", "/v1/workflow-progress", None).await;
        assert_eq!(now[0]["steps"][0]["reason"], "Where?");
        assert!(now[0]["steps"][0].get("live").is_none());
        let (_, run) = post(&h, &uri, json!({"do": "pass_node", "node": "b"})).await;
        assert_eq!(run["state"], "done");
        let (status, _) = post(&h, &uri, json!({"do": "cancel"})).await;
        assert_eq!(status, StatusCode::CONFLICT);

        let list = |q: &str| format!("/v1/workflow-runs?{q}");
        let (_, all) = call(&h.app, "GET", &list("task=fix-login"), None).await;
        assert_eq!(all.as_array().unwrap().len(), 1);
        let (_, none) = call(&h.app, "GET", &list("task=other"), None).await;
        assert_eq!(none, json!([]));
        let events = h.store.events_since(0, 1000).await.unwrap();
        let changed = events
            .iter()
            .filter(|e| e.kind.as_str() == "workflow.run_changed");
        let changed: Vec<_> = changed.collect();
        assert!(changed.len() >= 5);
        assert_eq!(changed[0].payload, json!({"run": id}));
    }

    #[tokio::test]
    async fn are_suggested_from_a_prompt_alone_as_long_as_someone_waits() {
        let (h, _dir) = task().await;
        let running = async |n: usize| {
            for _ in 0..500 {
                if h.steps.running().len() == n {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            panic!("not {n} run: {:?}", h.steps.running());
        };
        let app = h.app.clone();
        let ask = move || {
            let app = app.clone();
            let graph = json!({"nodes": [step("a")]});
            let body = json!({"prompt": "fix bugs", "project": "widget", "graph": graph,
                "earlier": ["be quick"]});
            tokio::spawn(
                async move { call(&app, "POST", "/v1/workflow-suggestions", Some(body)).await },
            )
        };
        let gone = ask();
        running(1).await;
        gone.abort();
        running(0).await;
        let asked = ask();
        running(1).await;
        let by = json!({"agent": "claude", "model": "opus", "effort": "high", "why": "hard"});
        let mut look = step("a");
        look["run_by"] = by;
        let plan = json!({"name": "Fix bugs", "why": "Short.", "nodes": [look]});
        h.steps.end("plan", Ok(plan.clone()), Some(0.5));
        let (status, found) = asked.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{found}");
        assert_eq!(
            (&found["name"], &found["cost_usd"]),
            (&json!("Fix bugs"), &json!(0.5))
        );
        assert_eq!(found["graph"]["nodes"][0]["id"], "a");
    }

    #[tokio::test]
    async fn are_suggested_at_once_and_planned_after() {
        let (h, _dir) = task().await;
        let wish = json!({"wish": "small"});
        let (_, run) = post(&h, "/v1/tasks/fix-login/workflow-runs", wish).await;
        assert_eq!(run["state"], "planning");
        works(&h, &run).await;
        h.steps.end("plan", Err("not logged in".into()), None);
        let run = reaches(&h, run["id"].as_str().unwrap(), "failed").await;
        assert!(run["reason"].as_str().unwrap().contains("not logged in"));
        let (_, options) = call(&h.app, "GET", "/v1/workflow-options", None).await;
        assert_eq!(options["agents"][0]["name"], "claude");
        assert_eq!(options["agents"][0]["can_verify"], true);
        assert_eq!(options["agents"][1]["can_verify"], false);
        let (status, _) = post(&h, "/v1/tasks/nope/workflow-runs", json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}
