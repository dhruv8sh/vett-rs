//! Each forge method hits its route with the right method, query and body.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use serde_json::{Value, json};
use vett_api::{
    CiJobsParams, CiLogParams, CiRerunReq, CiRunsParams, ForgeMetaParams, IssueShowParams,
    ItemChangeDto, ItemKindDto, ItemStateDto, ListParams, ViewItemsParams,
};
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
    let path = uri.path().to_string();
    let sent = String::from_utf8_lossy(&body).into_owned();
    seen.lock()
        .unwrap()
        .push((method.clone(), uri.to_string(), sent.clone()));
    let list = |items: Value| json!({ "items": items, "warnings": [] });
    let body = match (method.as_str(), path.as_str()) {
        ("GET", "/v1/forge/prs") => json!({ "items": [{
            "repo": "acme/widget", "number": 7, "title": "Fix", "author": "bob",
            "state": "open", "draft": false, "url": "u", "head_ref": "fix",
            "updated_at": "2026-11-26T00:00:00Z",
            "board_status": {"project": "Roadmap", "name": "In Review", "color": "PURPLE"}
        }], "warnings": [{"repo": "acme/gadget", "code": "internal",
                          "message": "board status unavailable: gh failed", "board": true}] }),
        ("GET", "/v1/forge/issues") => list(json!([])),
        ("GET", "/v1/forge/issues/show") => json!({
            "repo": "acme/widget", "kind": "issue", "number": 5, "title": "Bug", "author": "al",
            "state": "open", "url": "i", "milestone": null, "labels": [],
            "updated_at": "2026-11-25T00:00:00Z", "body": "broken",
            "comments": [{ "author": "bob", "body": "Still is." }]
        }),
        ("GET", "/v1/forge/milestones") => list(json!([{
            "repo": "acme/widget", "number": 3, "title": "v2.1", "description": "",
            "state": "open", "due_on": "2026-12-15T08:00:00Z", "open_issues": 3,
            "closed_issues": 1, "percent_complete": 25,
            "url": "https://github.com/acme/widget/milestone/3"
        }])),
        ("GET", "/v1/forge/milestones/items") => list(json!([{
            "repo": "acme/widget", "kind": "issue", "number": 7, "title": "Fix", "author": "bob",
            "state": "merged", "url": "u", "milestone": "v2.1", "labels": ["bug"],
            "updated_at": "2026-11-26T00:00:00Z"
        }, {
            "repo": "acme/widget", "kind": "issue", "number": 5, "title": "Bug", "author": "al",
            "state": "open", "url": "i", "milestone": "v2.1", "labels": [],
            "updated_at": "2026-11-25T00:00:00Z", "body": "broken",
            "linked_prs": [{"number": 7, "title": "Fix", "author": "bob", "state": "merged",
                            "url": "u",
                            "board_status": {"project": "Roadmap", "name": "Done", "color": "GREEN"}}],
            "board_status": {"project": "Roadmap", "name": "Backlog", "color": "GRAY"}
        }])),
        ("GET", "/v1/forge/project-views") => list(json!([{
            "repo": "acme/widget", "board": 7, "title": "Roadmap",
            "views": [{"number": 1, "name": "Bugs", "filter": "label:bug"},
                      {"number": 2, "name": "All"}]
        }])),
        ("GET", "/v1/forge/project-views/items") => json!({
            "items": [{"repo": "acme/widget", "number": 2, "title": "Crash", "url": "u",
                       "state": "open", "who": "ann +1",
                       "status": {"project": "Roadmap", "name": "Todo", "color": "GRAY"}}]
        }),
        ("GET", "/v1/forge/labels") => list(json!([{
            "repo": "acme/widget", "name": "bug", "color": "d73a4a", "description": "broken"
        }])),
        ("GET", "/v1/forge/ci/runs") => list(json!([{
            "repo": "acme/widget", "id": 50_298_346_094_u64, "workflow": "CI", "title": "Fix",
            "branch": "fix", "event": "push", "head_sha": "abc", "status": "completed",
            "conclusion": "failure", "failed": true, "attempt": 1, "pr": null, "url": "u",
            "created_at": "2026-11-26T00:00:00Z", "started_at": "2026-11-26T00:00:00Z",
            "updated_at": "2026-11-26T00:01:00Z", "duration_ms": 60_000
        }])),
        ("GET", "/v1/forge/ci/jobs") => json!({ "items": [{
            "id": 9, "name": "test", "status": "completed", "conclusion": "failure",
            "failed": true, "duration_ms": 5, "url": "j",
            "steps": [{"number": 1, "name": "make", "status": "completed",
                       "conclusion": "failure", "failed": true}]
        }] }),
        ("GET", "/v1/forge/ci/log") => json!({ "text": "error: 2", "truncated": true }),
        ("POST", "/v1/forge/ci/rerun") => serde_json::from_str(&sent).unwrap(),
        ("POST", "/v1/forge/items/acme/widget/1613/milestone") => {
            let req: Value = serde_json::from_str(&sent).unwrap();
            json!({ "repo": "acme/widget", "kind": req["kind"], "number": 1613,
                    "change": "milestone", "milestone": req["milestone"] })
        }
        ("POST", "/v1/forge/items/acme/widget/7/labels") => {
            let req: Value = serde_json::from_str(&sent).unwrap();
            json!({ "repo": "acme/widget", "kind": req["kind"], "number": 7,
                    "change": "labels", "add": req["add"], "remove": req["remove"],
                    "labels": req["add"] })
        }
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
async fn forge_methods_call_their_routes() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));

    let list = ListParams {
        scope: vett_api::ScopeParam::All,
        cwd: None,
        state: vett_api::StateParam::Open,
        mine: true,
        limit: 5,
        ..Default::default()
    };
    assert_eq!(client.prs(&list).await.unwrap().items.len(), 1);
    assert_eq!(client.issues(&list).await.unwrap().items.len(), 0);

    let milestones = client
        .milestones(&ForgeMetaParams {
            repo: Some("acme/widget".into()),
            ..ForgeMetaParams::default()
        })
        .await
        .unwrap();
    assert_eq!(milestones.items[0].percent_complete, 25);

    let items = client.milestone_items("acme/widget", 3).await.unwrap();
    assert_eq!(items.items[0].kind, ItemKindDto::Issue);
    assert_eq!(items.items[0].labels, ["bug"]);
    assert!(
        items.items[0].linked_prs.is_empty() && items.items[0].board_status.is_none(),
        "absent fields default"
    );
    assert_eq!(items.items[1].body, "broken");
    assert_eq!(items.items[1].linked_prs[0].number, 7);
    assert_eq!(items.items[1].linked_prs[0].state, ItemStateDto::Merged);

    let labels = client
        .labels(&ForgeMetaParams {
            project: Some("widget".into()),
            ..ForgeMetaParams::default()
        })
        .await
        .unwrap();
    assert_eq!(labels.items[0].color, "d73a4a");

    let set = client
        .set_milestone("acme/widget", ItemKindDto::Issue, 1613, Some("v2.1"))
        .await
        .unwrap();
    assert_eq!(
        set.change,
        ItemChangeDto::Milestone {
            milestone: Some("v2.1".into())
        }
    );
    let cleared = client
        .set_milestone("acme/widget", ItemKindDto::Issue, 1613, None)
        .await
        .unwrap();
    assert_eq!(cleared.change, ItemChangeDto::Milestone { milestone: None });

    let edited = client
        .edit_labels(
            "acme/widget",
            ItemKindDto::Pr,
            7,
            &["bug".to_string()],
            &["wip".to_string()],
        )
        .await
        .unwrap();
    assert_eq!(
        edited.change,
        ItemChangeDto::Labels {
            add: vec!["bug".into()],
            remove: vec!["wip".into()],
            labels: vec!["bug".into()],
        }
    );

    let seen = seen.lock().unwrap().clone();
    let uris: Vec<&str> = seen.iter().map(|(_, u, _)| u.as_str()).collect();
    assert_eq!(
        uris,
        [
            "/v1/forge/prs?scope=all&state=open&mine=true&limit=5",
            "/v1/forge/issues?scope=all&state=open&mine=true&limit=5",
            "/v1/forge/milestones?scope=all&repo=acme%2Fwidget",
            "/v1/forge/milestones/items?repo=acme%2Fwidget&number=3",
            "/v1/forge/labels?scope=all&project=widget",
            "/v1/forge/items/acme/widget/1613/milestone",
            "/v1/forge/items/acme/widget/1613/milestone",
            "/v1/forge/items/acme/widget/7/labels",
        ]
    );
    assert_eq!(seen[5].0, Method::POST);
    assert_eq!(
        serde_json::from_str::<Value>(&seen[5].2).unwrap(),
        json!({"kind": "issue", "milestone": "v2.1"})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen[6].2).unwrap(),
        json!({"kind": "issue", "milestone": null})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen[7].2).unwrap(),
        json!({"kind": "pr", "add": ["bug"], "remove": ["wip"]})
    );
}

#[tokio::test]
async fn an_issue_comes_with_its_text() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let params = IssueShowParams {
        repo: "acme/widget".into(),
        number: 5,
    };
    let shown = client.issue(&params).await.unwrap();
    assert_eq!(shown.issue.body, "broken");
    assert_eq!(shown.comments[0].author, "bob");
    let uri = seen.lock().unwrap()[0].1.clone();
    assert_eq!(uri, "/v1/forge/issues/show?repo=acme%2Fwidget&number=5");
}

#[tokio::test]
async fn ci_methods_call_their_routes() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let repo = || "acme/widget".to_string();

    let params = CiRunsParams {
        repo: Some(repo()),
        ..CiRunsParams::default()
    };
    let runs = client.ci_runs(&params).await.unwrap();
    let run = runs.items[0].id;
    let params = CiJobsParams {
        repo: repo(),
        run,
        refresh: true,
    };
    let jobs = client.ci_jobs(&params).await.unwrap();
    assert!(jobs.items[0].steps[0].failed);
    let params = CiLogParams {
        repo: repo(),
        job: 9,
        max: Some(100),
    };
    assert!(client.ci_log(&params).await.unwrap().truncated);
    let req = CiRerunReq { repo: repo(), run };
    assert_eq!(client.ci_rerun_failed(&req).await.unwrap(), req);

    let seen = seen.lock().unwrap().clone();
    let uris: Vec<String> = seen.iter().map(|(m, u, _)| format!("{m} {u}")).collect();
    assert_eq!(
        uris,
        [
            "GET /v1/forge/ci/runs?scope=all&repo=acme%2Fwidget&limit=20&refresh=false",
            "GET /v1/forge/ci/jobs?repo=acme%2Fwidget&run=50298346094&refresh=true",
            "GET /v1/forge/ci/log?repo=acme%2Fwidget&job=9&max=100",
            "POST /v1/forge/ci/rerun",
        ]
    );
}

#[tokio::test]
async fn board_status_and_board_warnings_come_through() {
    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), Seen::default()));
    let list = ListParams {
        scope: vett_api::ScopeParam::All,
        cwd: None,
        state: vett_api::StateParam::Open,
        mine: false,
        limit: 5,
        ..Default::default()
    };
    let prs = client.prs(&list).await.unwrap();
    let status = prs.items[0].board_status.as_ref().unwrap();
    assert_eq!(
        (
            status.project.as_str(),
            status.name.as_str(),
            status.color.as_str()
        ),
        ("Roadmap", "In Review", "PURPLE")
    );
    assert!(prs.warnings[0].board);
    let items = client.milestone_items("acme/widget", 3).await.unwrap();
    assert_eq!(
        items.items[1].board_status.as_ref().unwrap().name,
        "Backlog"
    );
    assert_eq!(
        items.items[1].linked_prs[0]
            .board_status
            .as_ref()
            .unwrap()
            .color,
        "GREEN"
    );
}

#[tokio::test]
async fn project_views_and_their_items() {
    let dir = private_tempdir();
    let seen = Seen::default();
    let client = Client::new(serve(dir.path(), seen.clone()));
    let views = client
        .project_views(&ForgeMetaParams {
            repo: Some("acme/widget".into()),
            ..ForgeMetaParams::default()
        })
        .await
        .unwrap();
    let board = &views.items[0];
    assert_eq!((board.board, board.title.as_str()), (7, "Roadmap"));
    assert_eq!(board.views[0].filter.as_deref(), Some("label:bug"));
    assert_eq!(board.views[1].filter, None, "absent filter defaults");

    let got = client
        .project_view_items(&ViewItemsParams {
            repo: "acme/widget".into(),
            board: 7,
            view: 1,
            refresh: true,
        })
        .await
        .unwrap();
    let item = &got.items[0];
    assert_eq!((item.number, item.who.as_str()), (2, "ann +1"));
    assert_eq!(item.state, ItemStateDto::Open);
    assert_eq!(item.status.as_ref().unwrap().name, "Todo");
    assert!(item.priority.is_none() && item.labels.is_empty() && item.linked_prs.is_empty());

    let seen = seen.lock().unwrap().clone();
    let uris: Vec<&str> = seen.iter().map(|(_, u, _)| u.as_str()).collect();
    assert_eq!(
        uris,
        [
            "/v1/forge/project-views?scope=all&repo=acme%2Fwidget",
            "/v1/forge/project-views/items?repo=acme%2Fwidget&board=7&view=1&refresh=true",
        ]
    );
}
