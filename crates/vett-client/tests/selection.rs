//! The selection methods hit their routes.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use serde_json::{Value, json};
use vett_api::ResolveRequestDto;
use vett_client::Client;

type Seen = Arc<Mutex<Vec<(Method, String, String)>>>;

async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> axum::Json<Value> {
    let path = uri.path().to_string();
    seen.lock().unwrap().push((
        method,
        path.clone(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    axum::Json(if path.ends_with("/selection") {
        json!({"profiles": [], "personas": [], "defaults": {"profile.task": "fast"}})
    } else if path.contains("/profiles/") {
        json!({"name": "fast", "origin": "project", "context": [], "path": "/p/fast.toml"})
    } else if path.ends_with("/resolve") {
        json!({"profile": "fast", "context": [{"path": "a.md", "origin": "flag"}],
               "on_fail": "explain", "rebuild_after_fix": false})
    } else {
        json!({"kind": "task", "profile": "fast", "cleared": "persona.review"})
    })
}

fn serve(dir: &Path, seen: Seen) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = Router::new().fallback(handler).with_state(seen);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

#[tokio::test]
async fn selection_calls_go_to_their_routes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));

    let cat = client.selection("widget").await.unwrap();
    assert_eq!(cat.defaults["profile.task"], "fast");
    assert_eq!(
        client.profile("widget", "fast").await.unwrap().path,
        "/p/fast.toml"
    );
    let set = client
        .set_default(Some("widget"), "task", "fast")
        .await
        .unwrap();
    assert_eq!(set.cleared.as_deref(), Some("persona.review"));
    client.set_default(None, "review", "calm").await.unwrap();
    client.forget_default(Some("widget"), "task").await.unwrap();
    client.forget_default(None, "task").await.unwrap();
    let req: ResolveRequestDto = serde_json::from_value(json!({"kind": "task"})).unwrap();
    let r = client.resolve_selection("widget", &req).await.unwrap();
    assert_eq!(r.context[0].origin, "flag");

    let seen = seen.lock().unwrap().clone();
    let got: Vec<(String, String)> = seen
        .iter()
        .map(|(m, p, _)| (m.to_string(), p.clone()))
        .collect();
    let want = [
        ("GET", "/v1/projects/widget/selection"),
        ("GET", "/v1/projects/widget/profiles/fast"),
        ("PUT", "/v1/projects/widget/defaults/task"),
        ("PUT", "/v1/defaults/review"),
        ("DELETE", "/v1/projects/widget/defaults/task"),
        ("DELETE", "/v1/defaults/task"),
        ("POST", "/v1/projects/widget/selection/resolve"),
    ];
    assert_eq!(
        got,
        want.iter()
            .map(|(m, p)| (m.to_string(), p.to_string()))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen[2].2).unwrap(),
        json!({"profile": "fast"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen[6].2).unwrap(),
        json!({"kind": "task"})
    );
}
