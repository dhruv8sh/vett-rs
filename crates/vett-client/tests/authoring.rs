//! The pull request and issue methods hit their routes with the right body.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use vett_api::{CreateIssueReq, CreatePrReq, IssueDraftReq, PrDraftReq, ReviewFindingRef};
use vett_client::Client;

type Seen = Arc<Mutex<Vec<(Method, String, Value)>>>;

fn task() -> Value {
    json!({"id": "t", "project": "widget", "project_id": "p", "repo": "acme/widget",
           "name": "42-fix", "slug": "42-fix", "kind": "dev", "owner": null,
           "branch": "vett/42-fix", "base": "main", "worktree": "/wt", "owned_paths": [],
           "status": "planned", "pr_number": 7, "created_at": "x", "updated_at": "x"})
}

async fn handler(
    State(seen): State<Seen>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let path = uri.to_string();
    seen.lock().unwrap().push((method, path.clone(), body));
    let answer = if path.ends_with("/board") {
        json!({"configured": true, "number": 3, "title": "Roadmap", "statuses": ["Todo"]})
    } else if path.contains("/pr/draft") {
        json!({"task": task(), "repo": "acme/widget", "base": "main", "head": "vett/42-fix",
               "ahead": 2, "title": "T", "body": "B", "generated": true})
    } else if path.ends_with("/pr") {
        json!({"task": task(), "repo": "acme/widget", "number": 7, "url": "u", "base": "main",
               "head": "vett/42-fix", "draft": false, "remote": "origin"})
    } else if path.ends_with("/issues/draft") {
        json!({"project": "widget", "project_id": "p", "repo": "acme/widget", "title": "T",
               "body": "B", "generated": false})
    } else if path.ends_with("/issues") {
        json!({"project": "widget", "project_id": "p", "repo": "acme/widget", "number": 8,
               "url": "u", "title": "T", "milestone": null, "open_in_browser": true})
    } else {
        json!({})
    };
    (StatusCode::OK, axum::Json(answer))
}

fn serve(dir: &Path, seen: Seen) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let app = Router::new().fallback(handler).with_state(seen);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

#[tokio::test]
async fn pr_and_issue_calls_use_their_routes() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let drafted = client
        .pr_draft(
            "42-fix",
            Some("widget"),
            &PrDraftReq {
                model: Some("haiku".into()),
                ..PrDraftReq::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((drafted.ahead, drafted.task.pr_number), (2, Some(7)));
    let created = client
        .create_pr(
            "42-fix",
            None,
            &CreatePrReq {
                title: "T".into(),
                draft: true,
                ..CreatePrReq::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(created.number, 7);
    assert!(!created.open_in_browser);
    let issue = client
        .issue_draft(&IssueDraftReq {
            from_review: Some(ReviewFindingRef {
                review: "abc".into(),
                comment: 2,
            }),
            ..IssueDraftReq::default()
        })
        .await
        .unwrap();
    assert_eq!(issue.title, "T");
    let opened = client
        .create_issue(&CreateIssueReq {
            project: Some("widget".into()),
            title: "T".into(),
            labels: vec!["bug".into()],
            ..CreateIssueReq::default()
        })
        .await
        .unwrap();
    assert!(opened.open_in_browser);
    let board = client.board("widget").await.unwrap();
    assert_eq!(board.statuses, ["Todo"]);
    let seen = seen.lock().unwrap();
    let paths: Vec<&str> = seen.iter().map(|(_, p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1/tasks/42%2Dfix/pr/draft?project=widget",
            "/v1/tasks/42%2Dfix/pr",
            "/v1/issues/draft",
            "/v1/issues",
            "/v1/projects/widget/board",
        ]
    );
    assert_eq!(seen[0].2["model"], "haiku");
    assert_eq!(seen[1].2["draft"], true);
    assert_eq!(seen[2].2["from_review"]["comment"], 2);
    assert_eq!(seen[3].2["labels"], json!(["bug"]));
    assert_eq!(seen[4].0, Method::GET);
}
