//! The tab-model protocol for a paired device: the same session the desktop has over the
//! model socket, on an upgraded connection of the device listener.

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use hyper_util::rt::TokioIo;
use vett_api::{ErrorBody, routes};
use vett_protocol::SessionId;

use super::Asker;
use crate::error::ApiError;
use crate::state::AppState;

/// What the device listener serves behind its gate: the daemon's routes and the model stream.
pub fn device_app(state: AppState) -> Router {
    let models = Router::new()
        .route(routes::MODELS, get(models))
        .with_state(state.clone());
    crate::app(state).merge(models)
}

async fn models(State(s): State<AppState>, Asker(reach): Asker, mut req: Request) -> Response {
    let wanted = req.headers().get(header::UPGRADE);
    if wanted.is_none_or(|v| v != routes::MODELS_PROTOCOL) {
        let hint = format!("send `Upgrade: {}`", routes::MODELS_PROTOCOL);
        return ApiError::usage(hint).into_response();
    }
    let Some(runtime) = s.packages.get().cloned() else {
        return ApiError(ErrorBody::new(
            vett_api::ErrorCode::Unavailable,
            "packages are still loading",
        ))
        .into_response();
    };
    let upgrade = hyper::upgrade::on(&mut req);
    let shutdown = s.shutdown.subscribe();
    tokio::spawn(async move {
        match upgrade.await {
            Ok(stream) => {
                let id = SessionId(format!("d{}", super::random_hex(4)));
                let stream = TokioIo::new(stream);
                crate::models_server::session(stream, runtime, id, reach, shutdown).await;
            }
            Err(e) => tracing::debug!(%e, "device model session not started"),
        }
    });
    let headers = [
        (header::CONNECTION, "upgrade"),
        (header::UPGRADE, routes::MODELS_PROTOCOL),
    ];
    (StatusCode::SWITCHING_PROTOCOLS, headers).into_response()
}
