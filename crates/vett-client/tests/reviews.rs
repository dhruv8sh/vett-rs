//! Each review method hits its route with the right method, query and body.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use vett_api::{
    ErrorBody, ErrorCode, ErrorEnvelope, ReviewDraftDto, ReviewListParams, ReviewLogParams,
    ReviewPrRef, StartReviewsRequest,
};
use vett_client::{Client, ClientError};

type Seen = Arc<Mutex<Vec<(Method, String, String)>>>;

fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

fn review(id: &str, state: &str) -> Value {
    json!({
        "id": id, "short_id": &id[id.len() - 8..], "project": "widget", "project_id": "p1",
        "repo": "acme/widget", "number": 7, "title": "Fix", "author": "bob",
        "url": "https://github.com/acme/widget/pull/7", "base_ref": "main", "head_sha": "abc",
        "effort": "medium", "state": state, "reason": null, "queued_at": "2026-11-26T00:00:00Z",
        "started_at": null, "finished_at": null, "posted_at": null, "log": "/l/x.log",
        "draft": { "verdict": "comment", "summary": "ok", "comments": [] }
    })
}

/// Records every request and answers by route.
async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let path = uri.path().to_string();
    seen.lock().unwrap().push((
        method.clone(),
        uri.to_string(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    let id = "0190aaaa-0000-7000-8000-00000000abcd";
    let body = match (method.as_str(), path.as_str()) {
        ("GET", "/v1/reviews/requests") => json!({ "items": [{
            "project": "widget", "project_id": "p1", "repo": "acme/widget", "number": 7,
            "title": "Fix", "author": "bob", "url": "u", "base_ref": "main", "head_ref": "fix",
            "head_sha": "abc", "updated_at": "2026-11-26T00:00:00Z", "is_draft": false,
            "review": { "id": id, "short_id": "0000abcd", "state": "drafted" }
        }], "warnings": [] }),
        ("POST", "/v1/reviews/start") | ("GET", "/v1/reviews") => json!([review(id, "queued")]),
        ("GET", "/v1/reviews/0000abcd/log") => json!({
            "offset": 3, "next_offset": 5, "data": "hi", "finished": true, "state": "drafted"
        }),
        ("POST", "/v1/reviews/0000abcd/post") => {
            if body.as_ref() == br#"{"allow_stale":false}"# {
                let env = ErrorEnvelope {
                    error: ErrorBody::new(ErrorCode::Conflict, "PR head moved since the draft")
                        .with_hint("the draft reviews abc"),
                };
                return (
                    StatusCode::CONFLICT,
                    axum::Json(serde_json::to_value(env).unwrap()),
                );
            }
            review(id, "posted")
        }
        ("POST", "/v1/reviews/0000abcd/cancel") => review(id, "cancelled"),
        ("DELETE", "/v1/reviews/0000abcd") => review(id, "failed"),
        _ => review(id, "drafted"),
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
async fn review_methods_call_their_routes() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));

    let requests = client.review_requests(Some("acme/widget")).await.unwrap();
    assert_eq!(requests.items[0].review.as_ref().unwrap().state, "drafted");
    let all = client.review_requests(None).await.unwrap();
    assert_eq!(all.items.len(), 1);

    let started = client
        .start_reviews(&StartReviewsRequest {
            prs: vec![ReviewPrRef {
                project: "widget".into(),
                number: 7,
            }],
            effort: Some("high".into()),
            ..StartReviewsRequest::default()
        })
        .await
        .unwrap();
    assert_eq!(started[0].state, "queued");

    let listed = client
        .reviews(&ReviewListParams {
            state: Some("queued,drafted".into()),
            limit: 5,
            project: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);

    let shown = client.review("0000abcd").await.unwrap();
    assert_eq!(shown.draft.unwrap().verdict, "comment");

    let draft: ReviewDraftDto =
        serde_json::from_value(serde_json::json!({"verdict": "approve", "summary": "lgtm"}))
            .unwrap();
    client.edit_review_draft("0000abcd", &draft).await.unwrap();

    match client.post_review("0000abcd", false).await.unwrap_err() {
        ClientError::Api(body) => {
            assert_eq!(body.code, ErrorCode::Conflict);
            assert_eq!(body.hint.as_deref(), Some("the draft reviews abc"));
        }
        other => panic!("unexpected {other:?}"),
    }
    let posted = client.post_review("0000abcd", true).await.unwrap();
    assert_eq!(posted.state, "posted");

    let cancelled = client
        .cancel_review("0000abcd", Some("not needed"))
        .await
        .unwrap();
    assert_eq!(cancelled.state, "cancelled");

    let chunk = client
        .review_log(
            "0000abcd",
            &ReviewLogParams {
                offset: 3,
                max: None,
            },
        )
        .await
        .unwrap();
    assert_eq!((chunk.data.as_str(), chunk.next_offset), ("hi", 5));

    let seen = seen.lock().unwrap().clone();
    let calls: Vec<(String, String, String)> = seen
        .into_iter()
        .map(|(m, u, b)| (m.to_string(), u, b))
        .collect();
    let draft_json = serde_json::to_string(&draft).unwrap();
    let want: Vec<(&str, &str, &str)> = vec![
        ("GET", "/v1/reviews/requests?project=acme%2Fwidget", ""),
        ("GET", "/v1/reviews/requests", ""),
        (
            "POST",
            "/v1/reviews/start",
            r#"{"prs":[{"project":"widget","number":7}],"pending":false,"effort":"high"}"#,
        ),
        ("GET", "/v1/reviews?state=queued%2Cdrafted&limit=5", ""),
        ("GET", "/v1/reviews/0000abcd", ""),
        ("PUT", "/v1/reviews/0000abcd/draft", &draft_json),
        (
            "POST",
            "/v1/reviews/0000abcd/post",
            r#"{"allow_stale":false}"#,
        ),
        (
            "POST",
            "/v1/reviews/0000abcd/post",
            r#"{"allow_stale":true}"#,
        ),
        (
            "POST",
            "/v1/reviews/0000abcd/cancel",
            r#"{"reason":"not needed"}"#,
        ),
        ("GET", "/v1/reviews/0000abcd/log?offset=3", ""),
    ];
    let got: Vec<(&str, &str, &str)> = calls
        .iter()
        .map(|(m, u, b)| (m.as_str(), u.as_str(), b.as_str()))
        .collect();
    assert_eq!(got, want);
}

#[tokio::test]
async fn review_keys_are_percent_encoded() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let _ = client.review("a/b c").await.unwrap();
    assert_eq!(seen.lock().unwrap()[0].1, "/v1/reviews/a%2Fb%20c");
}

#[tokio::test]
async fn delete_review_sends_delete_to_the_review() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let gone = client.delete_review("0000abcd").await.unwrap();
    assert_eq!(gone.state, "failed");
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].0, Method::DELETE);
    assert_eq!(seen[0].1, "/v1/reviews/0000abcd");
}
