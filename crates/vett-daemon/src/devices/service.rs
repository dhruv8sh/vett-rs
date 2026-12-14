//! The device listener and its endpoints.
//!
//! The local socket gets `POST /v1/devices/pairing`, `GET /v1/devices` and
//! `DELETE /v1/devices/{id}`. Opening pairing starts the TLS listener if it
//! is not running; the daemon also starts it at launch when devices are
//! paired. Until the local user pairs a device, nothing listens on the
//! network. On the listener, `POST /v1/devices/pair` is the only route
//! without a token; every other request needs a paired device's token and
//! passes [`super::gate::allowed`] before it reaches the daemon's handlers.

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use vett_api::{
    DeviceDto, DevicePairReq, DevicePairedDto, DevicePairingDto, DevicePairingReq, ErrorBody,
    ErrorCode, routes,
};

use super::listener::TlsListener;
use super::pairing::CODE_TTL;
use super::tls::Identity;
use super::{Device, DeviceOrigin, Devices, Scope, gate};

pub struct DeviceService {
    pub devices: Devices,
    dir: PathBuf,
    port: u16,
    /// The daemon's routes, served behind the gate.
    app: Router,
    identity: Mutex<Option<Arc<Identity>>>,
    /// Where the listener is bound, once started.
    listening: tokio::sync::Mutex<Option<SocketAddr>>,
}

type Failure = (StatusCode, Json<ErrorBody>);

fn fail(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Failure {
    (status, Json(ErrorBody::new(code, message)))
}

fn dto(d: &Device) -> DeviceDto {
    DeviceDto {
        id: d.id.clone(),
        name: d.name.clone(),
        scope: d.scope.as_str().to_string(),
        created_at: d.created_at.clone(),
    }
}

impl DeviceService {
    /// `dir` holds the paired devices and the listener's certificate.
    pub fn new(dir: PathBuf, port: u16, app: Router) -> Arc<Self> {
        Arc::new(Self {
            devices: Devices::open(&dir),
            dir,
            port,
            app,
            identity: Mutex::new(None),
            listening: tokio::sync::Mutex::new(None),
        })
    }

    fn identity(&self) -> std::io::Result<Arc<Identity>> {
        let mut slot = self
            .identity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(id) = slot.as_ref() {
            return Ok(id.clone());
        }
        let id = Arc::new(Identity::load_or_create(&self.dir)?);
        *slot = Some(id.clone());
        Ok(id)
    }

    /// At daemon start: listen if any device is paired. A failure is logged,
    /// never fatal: the local socket works regardless.
    pub async fn start_if_paired(self: &Arc<Self>) {
        if self.devices.store.list().is_empty() {
            return;
        }
        if let Err(e) = self.ensure_listening().await {
            tracing::warn!(%e, "device listener not started");
        }
    }

    /// Starts the TLS listener unless it runs already.
    pub async fn ensure_listening(self: &Arc<Self>) -> anyhow::Result<SocketAddr> {
        let mut listening = self.listening.lock().await;
        if let Some(addr) = *listening {
            return Ok(addr);
        }
        let config = self.identity()?.server_config()?;
        let addr = SocketAddr::from(([0, 0, 0, 0], self.port));
        let tcp = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| anyhow::anyhow!("cannot listen for devices on {addr}: {e}"))?;
        let bound = tcp.local_addr()?;
        let router = self.device_router();
        tokio::spawn(async move {
            if let Err(e) = axum::serve(TlsListener::new(tcp, config), router).await {
                tracing::error!(%e, "device listener stopped");
            }
        });
        tracing::info!(addr = %bound, "listening for paired devices");
        *listening = Some(bound);
        Ok(bound)
    }

    /// Routes for the local socket (the machine's own user).
    pub fn admin_routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route(routes::DEVICES_PAIRING, post(start_pairing))
            .route(routes::DEVICES, get(list))
            .route(routes::DEVICE, delete(revoke))
            .layer(middleware::map_response(crate::add_version_header))
            .with_state(self.clone())
    }

    /// What the TLS listener serves.
    fn device_router(self: &Arc<Self>) -> Router {
        let pair = Router::new()
            .route(routes::DEVICES_PAIR, post(pair))
            .layer(middleware::map_response(crate::add_version_header))
            .with_state(self.clone());
        self.app
            .clone()
            .merge(pair)
            .layer(middleware::from_fn_with_state(self.clone(), check))
    }
}

/// Token and allowlist, before any handler.
async fn check(State(svc): State<Arc<DeviceService>>, req: Request, next: Next) -> Response {
    if req.method() == Method::POST && req.uri().path() == routes::DEVICES_PAIR {
        return next.run(req).await;
    }
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    // 401 here, not `ErrorCode::Auth`'s status: that one means a forge login.
    let Some(device) = svc.devices.store.authenticate(token) else {
        return fail(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Refused,
            "this device is not paired; pair it again",
        )
        .into_response();
    };
    if !gate::allowed(
        device.scope,
        req.method(),
        req.uri().path(),
        req.uri().query(),
    ) {
        let why = if device.scope == Scope::Read && req.method() != Method::GET {
            "this device may only read; pair it with `vett device pair --write` to act"
        } else if device.scope == Scope::Write
            && gate::allowed(
                Scope::Launch,
                req.method(),
                req.uri().path(),
                req.uri().query(),
            )
        {
            "this device may not start work on this computer; pair it with `vett device pair --launch`"
        } else {
            "not available from a paired device"
        };
        return fail(StatusCode::FORBIDDEN, ErrorCode::Refused, why).into_response();
    }
    let mut req = req;
    req.extensions_mut().insert(DeviceOrigin {
        name: device.name.clone(),
    });
    next.run(req).await
}

async fn start_pairing(
    State(svc): State<Arc<DeviceService>>,
    Json(req): Json<DevicePairingReq>,
) -> Result<Json<DevicePairingDto>, Failure> {
    let bound = svc.ensure_listening().await.map_err(|e| {
        fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Unavailable,
            format!("{e:#}"),
        )
    })?;
    let fingerprint = svc
        .identity()
        .map_err(|e| {
            fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                e.to_string(),
            )
        })?
        .fingerprint_hex();
    let code = svc
        .devices
        .pairing
        .start(req.name, Scope::from_flags(req.write, req.launch));
    Ok(Json(DevicePairingDto {
        code,
        expires_in_secs: CODE_TTL.as_secs(),
        addresses: local_addresses(bound.port()),
        fingerprint,
    }))
}

async fn list(State(svc): State<Arc<DeviceService>>) -> Json<Vec<DeviceDto>> {
    Json(svc.devices.store.list().iter().map(dto).collect())
}

async fn revoke(
    State(svc): State<Arc<DeviceService>>,
    Path(id): Path<String>,
) -> Result<Json<DeviceDto>, Failure> {
    match svc.devices.store.revoke(&id) {
        Ok(Some(d)) => Ok(Json(dto(&d))),
        Ok(None) => Err(fail(
            StatusCode::NOT_FOUND,
            ErrorCode::NotFound,
            format!("no paired device {id}"),
        )),
        Err(e) => Err(fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            e.to_string(),
        )),
    }
}

async fn pair(
    State(svc): State<Arc<DeviceService>>,
    Json(req): Json<DevicePairReq>,
) -> Result<Json<DevicePairedDto>, Failure> {
    let fingerprint = svc
        .identity()
        .map_err(|e| {
            fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                e.to_string(),
            )
        })?
        .fingerprint_hex();
    let opened = svc
        .devices
        .pairing
        .redeem(&req.proof, &fingerprint)
        .map_err(|e| fail(StatusCode::FORBIDDEN, ErrorCode::Refused, e.to_string()))?;
    let name = opened
        .name
        .or_else(|| {
            Some(req.device_name.trim().chars().take(60).collect::<String>())
                .filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "phone".to_string());
    let scope = opened.scope;
    let (device, token) = svc
        .devices
        .store
        .add(&name, scope, jiff::Timestamp::now().to_string())
        .map_err(|e| {
            fail(
                StatusCode::INTERNAL_SERVER_ERROR,
                ErrorCode::Internal,
                e.to_string(),
            )
        })?;
    tracing::info!(id = %device.id, name = %device.name, scope = scope.as_str(), "paired a device");
    Ok(Json(DevicePairedDto {
        device_id: device.id,
        token,
        proof: opened.proof,
        scope: scope.as_str().to_string(),
    }))
}

/// This machine's address on the network a phone is likely on, with `port`.
/// A UDP socket "connected" to a public address picks the outgoing interface
/// without sending anything.
fn local_addresses(port: u16) -> Vec<String> {
    let probe = UdpSocket::bind("0.0.0.0:0").and_then(|s| {
        s.connect("192.0.2.1:9")?; // TEST-NET-1: never routed, nothing is sent
        s.local_addr()
    });
    match probe {
        Ok(addr) if !addr.ip().is_unspecified() && !addr.ip().is_loopback() => {
            vec![format!("{}:{port}", addr.ip())]
        }
        _ => Vec::new(),
    }
}
