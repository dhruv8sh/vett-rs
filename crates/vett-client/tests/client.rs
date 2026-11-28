use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use futures::StreamExt;
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope, HealthDto};
use vett_client::{Autostart, Client, ClientError, DaemonVersion};

/// The client only talks to sockets in private (0700) directories.
fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    dir
}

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
                    ": keep-alive\n\nid: 1\nevent: daemon.started\ndata: {\"seq\":1,\"at\":\"2026-11-26T00:00:00Z\",\"kind\":\"daemon.started\",\"project\":null,\"payload\":{}}\n\nevent: shutdown\ndata: {}\n\n",
                )
            }),
        )
}

#[tokio::test]
async fn decodes_success() {
    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), app()));
    let health: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(health.version, "9.9.9");
}

#[tokio::test]
async fn records_what_the_daemon_said_about_its_version() {
    let dir = private_tempdir();
    let versioned = app().layer(axum::middleware::map_response(
        |mut resp: axum::response::Response| async move {
            resp.headers_mut().insert(
                "x-vett-version",
                axum::http::HeaderValue::from_static("9.9.9"),
            );
            resp
        },
    ));
    let client = Client::new(serve(dir.path(), versioned));
    assert_eq!(client.daemon_version(), DaemonVersion::NotSeen);
    let _: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(
        client.daemon_version(),
        DaemonVersion::Reported("9.9.9".into())
    );

    // A pre-handshake daemon answers without the header.
    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), app()));
    let _: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(client.daemon_version(), DaemonVersion::Unreported);

    // No answer at all leaves it unseen.
    let dir = private_tempdir();
    let client = Client::new(dir.path().join("missing.sock"));
    let _ = client.get::<HealthDto>("/v1/health").await;
    assert_eq!(client.daemon_version(), DaemonVersion::NotSeen);
}

#[tokio::test]
async fn records_the_daemon_build_fingerprint() {
    let dir = private_tempdir();
    let built = app().layer(axum::middleware::map_response(
        |mut resp: axum::response::Response| async move {
            resp.headers_mut().insert(
                "x-vett-build",
                axum::http::HeaderValue::from_static("abc123"),
            );
            resp
        },
    ));
    let client = Client::new(serve(dir.path(), built));
    assert_eq!(client.daemon_build(), None);
    let _: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(client.daemon_build().as_deref(), Some("abc123"));

    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), app()));
    let _: HealthDto = client.get("/v1/health").await.unwrap();
    assert_eq!(client.daemon_build(), None);
}

#[tokio::test]
async fn an_unknown_endpoint_means_an_older_daemon() {
    let dir = private_tempdir();
    let old = Router::new().fallback(|| async {
        (
            StatusCode::NOT_FOUND,
            Json(ErrorEnvelope {
                error: ErrorBody::new(ErrorCode::NotFound, "no such endpoint: GET /v1/x"),
            }),
        )
            .into_response()
    });
    let client = Client::new(serve(dir.path(), old));
    let err = client.get::<HealthDto>("/v1/x").await.unwrap_err();
    assert!(matches!(err, ClientError::DaemonOlder(_)), "{err:?}");
    let body = err.body();
    assert_eq!(body.code, ErrorCode::NotFound);
    assert!(
        body.message.contains(
            "the running daemon is older than this trd; run `vett daemon stop` and retry"
        ),
        "{}",
        body.message
    );

    // A real not-found (a missing project, say) keeps its own message.
    let dir = private_tempdir();
    let other = Router::new().fallback(|| async {
        (
            StatusCode::NOT_FOUND,
            Json(ErrorEnvelope {
                error: ErrorBody::new(ErrorCode::NotFound, "no such project"),
            }),
        )
            .into_response()
    });
    let client = Client::new(serve(dir.path(), other));
    match client.get::<HealthDto>("/v1/x").await.unwrap_err() {
        ClientError::Api(b) => assert_eq!(b.message, "no such project"),
        e => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn decodes_error_envelope() {
    let dir = private_tempdir();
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
    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), app()));
    let err = client.get::<HealthDto>("/v1/plain").await.unwrap_err();
    assert_eq!(err.body().code, ErrorCode::Usage);
    assert!(err.body().message.contains("bad query"));
}

#[tokio::test]
async fn no_daemon_is_daemon_unavailable() {
    let dir = private_tempdir();
    let err = Client::new(dir.path().join("missing.sock"))
        .get::<HealthDto>("/v1/health")
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::DaemonUnavailable { .. }));
    assert_eq!(err.body().code.exit_code(), 6);
}

#[tokio::test]
async fn autostart_that_never_binds_times_out_naming_the_log() {
    let dir = private_tempdir();
    let log = dir.path().join("logs/daemon.log");
    let client = Client::new(dir.path().join("missing.sock")).with_autostart(Autostart {
        program: PathBuf::from("true"),
        log_file: log.clone(),
        startup_error: dir.path().join("startup-error.json"),
        wait: Duration::from_millis(300),
    });
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    let hint = err.body().hint.unwrap();
    assert!(hint.contains(&log.display().to_string()), "{hint}");
    assert!(log.parent().unwrap().is_dir());
}

#[tokio::test]
async fn parses_event_stream_and_skips_comments() {
    let dir = private_tempdir();
    let client = Client::new(serve(dir.path(), app()));
    let mut events = client.events(vett_client::Since::After(0)).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(2), events.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.seq, 1);
    assert_eq!(first.kind, "daemon.started");
    assert!(events.next().await.is_none());
}

#[tokio::test]
async fn autostart_failure_returns_the_daemons_recorded_error_immediately() {
    let dir = private_tempdir();
    let startup_error = dir.path().join("startup-error.json");
    let script = format!(
        "echo '{{\"code\":\"invalid\",\"message\":\"bad config\",\"hint\":\"fix it\"}}' > {}; exit 2",
        startup_error.display()
    );
    let fake = dir.path().join("fake-daemon");
    std::fs::write(&fake, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let client = Client::new(dir.path().join("missing.sock")).with_autostart(Autostart {
        program: fake,
        log_file: dir.path().join("daemon.log"),
        startup_error,
        wait: Duration::from_secs(10),
    });
    let started = std::time::Instant::now();
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let body = err.body();
    assert_eq!(body.code, ErrorCode::Invalid);
    assert!(body.message.contains("bad config"), "{body:?}");
    assert_eq!(body.hint.as_deref(), Some("fix it"));
}

#[tokio::test]
async fn autostart_failure_without_recorded_error_names_status_and_log() {
    let dir = private_tempdir();
    let log = dir.path().join("daemon.log");
    let client = Client::new(dir.path().join("missing.sock")).with_autostart(Autostart {
        program: PathBuf::from("false"),
        log_file: log.clone(),
        startup_error: dir.path().join("startup-error.json"),
        wait: Duration::from_secs(10),
    });
    let started = std::time::Instant::now();
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(2));
    let body = err.body();
    assert_eq!(body.code, ErrorCode::DaemonUnavailable);
    assert!(body.message.contains("status 1"), "{body:?}");
    assert!(body.hint.unwrap().contains(&log.display().to_string()));
}

/// A socket whose "daemon" accepts connections and never answers.
fn serve_silence(dir: &Path) -> PathBuf {
    let socket = dir.join("silent.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    socket
}

#[tokio::test]
async fn unresponsive_daemon_times_out_as_unavailable() {
    let dir = private_tempdir();
    let client = Client::new(serve_silence(dir.path()))
        .with_timeouts(Duration::from_millis(200), Duration::from_millis(300));
    let started = std::time::Instant::now();
    let err = client.get::<HealthDto>("/v1/health").await.unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(
        matches!(err, ClientError::DaemonUnavailable { .. }),
        "{err:?}"
    );
    let body = err.body();
    assert_eq!(body.code.exit_code(), 6);
    assert!(body.message.contains("did not respond"), "{body:?}");
    assert!(body.hint.unwrap().contains("vett daemon stop"));

    let Err(err) = client.events(vett_client::Since::Now).await else {
        panic!("an unanswered event stream must time out")
    };
    assert!(
        matches!(err, ClientError::DaemonUnavailable { .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn socket_in_a_shared_directory_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = private_tempdir();
    let socket = serve(dir.path(), app());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let err = Client::new(socket)
        .get::<HealthDto>("/v1/health")
        .await
        .unwrap_err();
    let body = err.body();
    assert_eq!(body.code, ErrorCode::Invalid, "{body:?}");
    assert!(body.message.contains("not a private directory"), "{body:?}");
    assert!(body.hint.unwrap().contains("VETT_RUNTIME_DIR"));
}
