use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::forge::ItemState;
use trd_daemon::config::Config;
use trd_daemon::state::{AppState, Ports};
use trd_paths::Paths;
use trd_testkit::builders::{pr, repo_info};
use trd_testkit::fakes::{FakeForge, FakeVcs, FixedClock, MemStore, SeqIds};

pub struct Harness {
    _home: tempfile::TempDir,
    pub state: AppState,
    pub app: Router,
    pub forge: Arc<FakeForge>,
    pub vcs: Arc<FakeVcs>,
}

pub fn harness() -> Harness {
    let home = tempfile::tempdir().unwrap();
    let forge = Arc::new(FakeForge::with_user("octocat"));
    let vcs = Arc::new(FakeVcs::default());
    let store = Arc::new(MemStore::default());
    let ports = Ports {
        store: store.clone(),
        tasks: store,
        forge: forge.clone(),
        vcs: vcs.clone(),
        clock: Arc::new(FixedClock::default()),
        ids: Arc::new(SeqIds::default()),
    };
    let state = AppState::new(ports, Paths::from_home(home.path()), Config::default());
    let app = trd_daemon::app(state.clone());
    Harness {
        _home: home,
        state,
        app,
        forge,
        vcs,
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
async fn health_and_status() {
    let h = harness();
    let (status, body) = call(&h.app, "GET", "/v1/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    assert_eq!(body["version"], trd_api::VERSION);

    h.register("/src/widget", "acme/widget").await;
    let (_, status_body) = call(&h.app, "GET", "/v1/status", None).await;
    assert_eq!(status_body["projects"], 1);
    assert!(
        status_body["socket"]
            .as_str()
            .unwrap()
            .ends_with("run/trd.sock")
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
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"]["code"], "invalid");
}

#[tokio::test]
async fn identity_is_saved_to_config() {
    let h = harness();
    let (status, body) = call(&h.app, "POST", "/v1/setup/identity", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["login"], "octocat");
    let saved = Config::load(&h.state.paths.config_file()).unwrap();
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

use trd_core::event::{EventKind, NewEvent};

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
        .prefix("trd")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(home.path());
    trd_paths::ensure_private_dir(&paths.runtime_dir).unwrap();
    std::fs::write(paths.socket(), "stale").unwrap();

    let first = tokio::spawn(trd_daemon::run(trd_daemon::RunOptions {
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

    let second = trd_daemon::run(trd_daemon::RunOptions {
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    assert!(
        second.downcast_ref::<trd_daemon::LockError>().is_some(),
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
        .header("host", "trd")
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
        .prefix("trd")
        .tempdir_in("/tmp")
        .unwrap();
    let paths = Paths::from_home(home.path());
    std::fs::create_dir_all(&paths.config_dir).unwrap();
    std::fs::write(paths.config_file(), "[user]\nlogn = \"typo\"\n").unwrap();

    let err = trd_daemon::run(trd_daemon::RunOptions {
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    let body = trd_daemon::startup_error_body(&err);
    assert_eq!(body.code, trd_api::ErrorCode::Invalid);
    assert!(body.message.contains("logn"), "{body:?}");
    assert!(!paths.socket().exists(), "no socket may be left behind");
    let recorded: trd_api::ErrorBody =
        serde_json::from_slice(&std::fs::read(paths.startup_error_file()).unwrap()).unwrap();
    assert_eq!(recorded, body);

    // Fixing the config lets the next start succeed, and it clears the recorded error.
    std::fs::remove_file(paths.config_file()).unwrap();
    let daemon = tokio::spawn(trd_daemon::run(trd_daemon::RunOptions {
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

/// Serves the harness app on a real Unix socket for `trd_client`.
fn serve_on_socket(h: &Harness, dir: &std::path::Path) -> std::path::PathBuf {
    let run = dir.join("run");
    trd_paths::ensure_private_dir(&run).unwrap();
    let socket = run.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = h.app.clone();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

async fn next_event(
    stream: &mut trd_client::EventStream,
) -> Option<Result<trd_api::EventDto, trd_client::ClientError>> {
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
    let client = trd_client::Client::new(serve_on_socket(&h, dir.path()));
    let mut stream = client.events(trd_client::Since::After(0)).await.unwrap();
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
    let client = trd_client::Client::new(serve_on_socket(&h, dir.path()));
    let mut stream = client.events(trd_client::Since::Now).await.unwrap();
    h.register("/src/widget", "acme/widget").await;
    let first = next_event(&mut stream).await.unwrap().unwrap();
    assert_eq!((first.seq, first.kind.as_str()), (4, "project.registered"));
}

#[tokio::test]
async fn refused_runtime_dir_gets_no_error_file_and_symlinks_are_not_followed() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::Builder::new()
        .prefix("trd")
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

    let err = trd_daemon::run(trd_daemon::RunOptions {
        paths: paths.clone(),
    })
    .await
    .unwrap_err();
    assert_eq!(
        trd_daemon::startup_error_body(&err).code,
        trd_api::ErrorCode::Invalid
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
    assert_eq!(task["branch"], "trd/fix-login");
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

    let (status, abandoned) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({ "remove_worktree": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{abandoned}");
    assert_eq!(abandoned["status"], "abandoned");

    let (status, again) = call(
        &h.app,
        "POST",
        "/v1/tasks/fix-login/abandon",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{again}");
    assert_eq!(again["error"]["code"], "refused");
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
