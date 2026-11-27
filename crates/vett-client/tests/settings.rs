//! The settings methods hit their routes, with the scope in the query.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use serde_json::{Value, json};
use vett_client::Client;

type Seen = Arc<Mutex<Vec<(Method, String, String)>>>;

fn setting() -> Value {
    json!({
        "key": "agent.review.model", "section": "agents", "kind": "text",
        "value": "opus", "source": "project", "inherited": "", "inherited_source": "system",
        "default": "", "description": "d"
    })
}

async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> axum::Json<Value> {
    seen.lock().unwrap().push((
        method.clone(),
        uri.to_string(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    axum::Json(if method == Method::GET {
        json!({"scope": "widget", "project_id": "p1", "settings": [setting()]})
    } else {
        setting()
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
async fn list_set_and_unset_go_to_their_routes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));

    let all = client.settings(Some("acme/widget")).await.unwrap();
    assert_eq!(
        all.get("agent.review.model").unwrap().as_text(),
        Some("opus")
    );
    client.settings(None).await.unwrap();
    let one = client
        .set_setting("agent.review.model", Some("widget"), json!("opus"))
        .await
        .unwrap();
    assert_eq!(one.source, "project");
    client.unset_setting("confirm.bulk", None).await.unwrap();

    let seen = seen.lock().unwrap().clone();
    let calls: Vec<(Method, &str)> = seen
        .iter()
        .map(|(m, u, _)| (m.clone(), u.as_str()))
        .collect();
    assert_eq!(
        calls,
        [
            (Method::GET, "/v1/settings?project=acme%2Fwidget"),
            (Method::GET, "/v1/settings"),
            (
                Method::PUT,
                "/v1/settings/agent%2Ereview%2Emodel?project=widget"
            ),
            (Method::DELETE, "/v1/settings/confirm%2Ebulk"),
        ]
    );
    let body: Value = serde_json::from_str(&seen[2].2).unwrap();
    assert_eq!(body, json!({"value": "opus"}));
}
