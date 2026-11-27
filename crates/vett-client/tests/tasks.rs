//! The task methods hit their routes with the right body.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::json;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, IssueRef, SuggestBaseReq};
use vett_client::{Client, ClientError};

type Seen = Arc<Mutex<Vec<(Method, String, String)>>>;

async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let body = String::from_utf8_lossy(&body).into_owned();
    seen.lock()
        .unwrap()
        .push((method, uri.to_string(), body.clone()));
    if body.contains("nobody") {
        let env = ErrorEnvelope {
            error: ErrorBody::new(ErrorCode::DependencyMissing, "no claude")
                .with_hint("install Claude Code"),
        };
        return (
            StatusCode::from_u16(ErrorCode::DependencyMissing.http_status()).unwrap(),
            axum::Json(serde_json::to_value(env).unwrap()),
        );
    }
    (
        StatusCode::OK,
        axum::Json(json!({"base": "release/2.1", "reason": "linked PR", "default_branch": "main"})),
    )
}

fn serve(dir: &Path, seen: Seen) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = Router::new().fallback(handler).with_state(seen);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

#[tokio::test]
async fn suggest_base_posts_the_project_and_issue() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let req = SuggestBaseReq {
        project: Some("widget".into()),
        cwd: None,
        issue: Some(IssueRef {
            repo: "acme/widget".into(),
            number: 40,
        }),
        ..SuggestBaseReq::default()
    };
    let s = client.suggest_base(&req).await.unwrap();
    assert_eq!(
        (
            s.base.as_str(),
            s.reason.as_str(),
            s.default_branch.as_str()
        ),
        ("release/2.1", "linked PR", "main")
    );
    let (method, uri, body) = seen.lock().unwrap()[0].clone();
    assert_eq!(method, Method::POST);
    assert_eq!(uri, "/v1/tasks/suggest-base");
    let body: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        body,
        json!({"project": "widget", "issue": {"repo": "acme/widget", "number": 40}})
    );

    let missing = SuggestBaseReq {
        project: Some("nobody".into()),
        ..SuggestBaseReq::default()
    };
    match client.suggest_base(&missing).await.unwrap_err() {
        ClientError::Api(b) => assert_eq!(b.code, ErrorCode::DependencyMissing),
        other => panic!("unexpected {other:?}"),
    }
}
