//! Pairing a device over the TLS listener, end to end: the daemon's device
//! service with a stand-in for its routes, and the client a phone uses.

use std::sync::Arc;

use axum::Router;
use axum::routing::{get, post};
use tower::ServiceExt;
use vett_api::{DevicePairingDto, DevicePairingReq, routes};
use vett_client::{Client, PairError};
use vett_daemon::devices::DeviceService;

fn stand_in() -> Router {
    Router::new()
        .route(
            routes::STATUS,
            get(|| async { axum::Json(serde_json::json!({"ok": true})) }),
        )
        .route(routes::COSTS, get(|| async { "secret" }))
        .route(
            "/v1/reviews/{id}/post",
            post(|| async { axum::Json(serde_json::json!({})) }),
        )
}

/// Opens pairing through the admin routes (as `vett device pair` does).
async fn open_pairing(svc: &Arc<DeviceService>, write: bool) -> DevicePairingDto {
    let req = axum::http::Request::post(routes::DEVICES_PAIRING)
        .header("content-type", "application/json")
        .body(axum::body::Body::from(
            serde_json::to_vec(&DevicePairingReq {
                name: None,
                write,
                launch: false,
            })
            .unwrap(),
        ))
        .unwrap();
    let res = svc.admin_routes().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    // Without it, the CLI takes the daemon for an older build and stops it.
    assert_eq!(res.headers()["x-vett-version"], vett_api::VERSION);
    let body = http_body_util::BodyExt::collect(res.into_body())
        .await
        .unwrap()
        .to_bytes();
    serde_json::from_slice(&body).unwrap()
}

async fn service() -> (tempfile::TempDir, Arc<DeviceService>, String) {
    let dir = tempfile::tempdir().unwrap();
    let svc = DeviceService::new(dir.path().join("devices"), 0, stand_in());
    let addr = svc.ensure_listening().await.unwrap();
    (dir, svc, format!("127.0.0.1:{}", addr.port()))
}

#[tokio::test]
async fn a_paired_device_reads_but_only_what_is_allowed() {
    let (_dir, svc, addr) = service().await;
    let pairing = open_pairing(&svc, false).await;
    let (endpoint, scope) = vett_client::pair(&addr, &pairing.code, "Pixel")
        .await
        .unwrap();
    assert_eq!(scope, "read");
    assert_eq!(
        vett_client::fingerprint_hex(&endpoint.fingerprint),
        pairing.fingerprint
    );
    assert_eq!(svc.devices.store.list()[0].name, "Pixel");

    let phone = Client::remote(endpoint.clone());
    let status: serde_json::Value = phone.get(routes::STATUS).await.unwrap();
    assert_eq!(status["ok"], true);
    assert!(
        phone.get::<String>(routes::COSTS).await.is_err(),
        "not on the allowlist"
    );
    let posted = phone
        .post::<_, serde_json::Value>("/v1/reviews/r1/post", &serde_json::json!({}))
        .await;
    assert!(posted.is_err(), "read scope cannot act");

    let stranger = Client::remote(vett_client::RemoteEndpoint {
        token: "nope".into(),
        ..endpoint
    });
    assert!(
        stranger
            .get::<serde_json::Value>(routes::STATUS)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn write_scope_may_act() {
    let (_dir, svc, addr) = service().await;
    let pairing = open_pairing(&svc, true).await;
    let (endpoint, scope) = vett_client::pair(&addr, &pairing.code, "Pixel")
        .await
        .unwrap();
    assert_eq!(scope, "write");
    let phone = Client::remote(endpoint);
    phone
        .post::<_, serde_json::Value>("/v1/reviews/r1/post", &serde_json::json!({}))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_wrong_code_is_refused_and_the_right_one_works_once() {
    let (_dir, svc, addr) = service().await;
    let pairing = open_pairing(&svc, false).await;
    let wrong = vett_client::pair(&addr, "0000000000000000", "x").await;
    assert!(matches!(wrong, Err(PairError::Refused)), "{wrong:?}");
    vett_client::pair(&addr, &pairing.code, "x").await.unwrap();
    let again = vett_client::pair(&addr, &pairing.code, "x").await;
    assert!(matches!(again, Err(PairError::Refused)), "{again:?}");
}
