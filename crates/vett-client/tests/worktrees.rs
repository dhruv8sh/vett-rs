//! The worktree methods hit their routes with the right method, query and body.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use vett_api::{ErrorCode, PruneReq, ScopeParam, ScopeParams};
use vett_client::Client;

type Seen = Arc<Mutex<Vec<(Method, String, String)>>>;

fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    seen.lock().unwrap().push((
        method.clone(),
        uri.to_string(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    let body = match (method.as_str(), uri.path()) {
        ("GET", "/v1/worktrees/map") => json!({
            "items": [
                {"project": "widget", "path": "/src/widget", "branch": "main", "head": "abc",
                 "detached": false, "kind": "main", "dirty": false, "missing": false,
                 "agents": [{"pid": 7, "started": "2026-12-04T10:00:00Z", "vett_task": "fix"}]},
                {"project": "widget", "path": "/src/old", "head": "def", "detached": true,
                 "kind": "other", "missing": true}
            ],
            "warnings": [],
            "agents_error": {"code": "internal", "message": "no /proc"}
        }),
        ("POST", "/v1/worktrees/prune") => json!({
            "removed": ["/src/old"],
            "skipped": [{"path": "/src/dirty", "reason": "local changes"}],
            "failed": [{"path": "/src/x", "error": {"code": "conflict", "message": "busy"}}]
        }),
        _ => return (StatusCode::NOT_FOUND, axum::Json(json!({}))),
    };
    (StatusCode::OK, axum::Json(body))
}

fn serve(dir: &Path, seen: Seen) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = Router::new().fallback(handler).with_state(seen);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

#[tokio::test]
async fn worktree_methods_call_their_routes() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));

    let map = client
        .worktree_map(&ScopeParams {
            scope: ScopeParam::Current,
            cwd: Some("/src/widget".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(map.items[0].kind, "main");
    let agent = &map.items[0].agents.as_ref().unwrap()[0];
    assert_eq!((agent.pid, agent.vett_task.as_deref()), (7, Some("fix")));
    assert_eq!(
        map.items[1].agents, None,
        "absent agents default to unknown"
    );
    assert_eq!(map.items[1].dirty, None);
    assert!(map.items[1].missing && map.items[1].task.is_none());
    assert_eq!(map.agents_error.unwrap().code, ErrorCode::Internal);

    let report = client
        .worktree_prune(&PruneReq {
            force: true,
            dry_run: true,
            ..PruneReq::default()
        })
        .await
        .unwrap();
    assert_eq!(report.removed, ["/src/old"]);
    assert_eq!(report.skipped[0].reason, "local changes");
    assert_eq!(report.failed[0].error.code, ErrorCode::Conflict);

    let seen = seen.lock().unwrap().clone();
    assert_eq!(
        seen[0].1,
        "/v1/worktrees/map?scope=current&cwd=%2Fsrc%2Fwidget"
    );
    assert_eq!(
        (seen[1].0.as_str(), seen[1].1.as_str()),
        ("POST", "/v1/worktrees/prune")
    );
    let sent: Value = serde_json::from_str(&seen[1].2).unwrap();
    assert_eq!(sent["force"], true);
    assert_eq!(sent["dry_run"], true);
    assert_eq!(sent["scope"], "all");
}
