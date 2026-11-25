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
    let ports = Ports {
        store: Arc::new(MemStore::default()),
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
