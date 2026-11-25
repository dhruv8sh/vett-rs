use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use futures::StreamExt;
use trd_api::{ErrorBody, ErrorCode, ErrorEnvelope, HealthDto};
use trd_client::{Autostart, Client, ClientError};

fn serve(dir: &Path, app: Router) -> PathBuf {
    let socket = dir.join("t.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    socket
}

fn app() -> Router {
    Router::new()
        .route("/v1/health", get(|| async { Json(HealthDto { ok: true, version: "9.9.9".into(), pid: 1 }) }))
        .route(
            "/v1/broken",
            get(|| async {
                (
                    StatusCode::CONFLICT,
                    Json(ErrorEnvelope { error: ErrorBody::new(ErrorCode::Conflict, "nope").with_hint("try again") }),
                )
                    .into_response()
            }),
        )
        .route("/v1/plain", get(|| async { (StatusCode::BAD_REQUEST, "bad query").into_response() }))
        .route(
            "/v1/events",
            get(|| async {
                (
                    [("content-type", "text/event-stream")],
                    ": keep-alive\n\nid: 1\nevent: daemon.started\ndata: {\"seq\":1,\"at\":\"2026-11-26T00:00:00Z\",\"kind\":\"daemon.started\",\"project\":null,\"payload\":{}}\n\n",
                )
            }),
        )
}

#[tokio::test]
async fn decodes_success() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()));
    let health: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(health.version, "9.9.9");
}

#[tokio::test]
async fn decodes_error_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()));
    match client.get::<HealthDto>("/v1/broken").await.unwrap_err() {
        ClientError::Api(body) => {
            assert_eq!(body.code, ErrorCode::Conflict);
            assert_eq!(body.hint.as_deref(), Some("try again"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn non_json_400_is_usage() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()));
    let err = client.get::<HealthDto>("/v1/plain").await.unwrap_err();
    assert_eq!(err.body().code, ErrorCode::Usage);
    assert!(err.body().message.contains("bad query"));
}

#[tokio::test]
async fn no_daemon_is_daemon_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let err = Client::new(dir.path().join("missing.sock"))
        .get::<HealthDto>("/v1/health")
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::DaemonUnavailable { .. }));
    assert_eq!(err.body().code.exit_code(), 6);
}

#[tokio::test]
async fn autostart_that_never_binds_times_out_naming_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("logs/daemon.log");
    let client = Client::new(dir.path().join("missing.sock")).with_autostart(Autostart {
        program: PathBuf::from("true"),
        log_file: log.clone(),
        wait: Duration::from_millis(300),
    });
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(
        err.to_string().contains(&log.display().to_string()),
        "{err}"
    );
    assert!(log.parent().unwrap().is_dir());
}

#[tokio::test]
async fn parses_event_stream_and_skips_comments() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(serve(dir.path(), app()));
    let mut events = client.events(None).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(first.kind, "daemon.started");
    assert!(events.next().await.is_none());
}
