//! The device listener and its endpoints.
//!
//! The local socket gets the admin routes: whether the listener is on
//! (`/v1/devices/access`), opening pairing, listing and revoking. On the listener,
//! `POST /v1/devices/pair` is the only route without a token; every other request needs a
//! paired device's token and passes [`super::gate::allowed`] before it reaches a handler.

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use tokio::task::AbortHandle;
use vett_api::{
    DeviceAccessDto, DeviceAccessReq, DeviceDto, DevicePairReq, DevicePairedDto, DevicePairingDto,
    DevicePairingReq, ErrorBody, ErrorCode, ErrorEnvelope, routes,
};

use super::listener::{ConnInfo, Links, TlsListener};
use super::pairing::CODE_TTL;
use super::tls::Identity;
use super::{Access, Device, DeviceOrigin, Devices, Scope, gate};

/// The listener while it runs.
struct Listening {
    addr: SocketAddr,
    port: u16,
    task: AbortHandle,
}

pub struct DeviceService {
    pub devices: Devices,
    dir: PathBuf,
    /// The daemon's routes, served behind the gate.
    app: Router,
    identity: Mutex<Option<Arc<Identity>>>,
    links: Links,
    listening: tokio::sync::Mutex<Option<Listening>>,
}

type Failure = (StatusCode, Json<ErrorEnvelope>);

fn fail(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Failure {
    let error = ErrorBody::new(code, message);
    (status, Json(ErrorEnvelope { error }))
}

fn broken(e: &impl std::fmt::Display) -> Failure {
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    fail(status, ErrorCode::Internal, e.to_string())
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
    /// `dir` holds the paired devices and the listener's certificate; `app` is what devices
    /// reach through the gate ([`super::device_app`]).
    pub fn new(dir: PathBuf, app: Router) -> Arc<Self> {
        Arc::new(Self {
            devices: Devices::open(&dir),
            dir,
            app,
            identity: Mutex::new(None),
            links: Links::default(),
            listening: tokio::sync::Mutex::new(None),
        })
    }

    fn identity(&self) -> std::io::Result<Arc<Identity>> {
        let mut slot = self.identity.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = slot.as_ref() {
            return Ok(id.clone());
        }
        let id = Arc::new(Identity::load_or_create(&self.dir)?);
        *slot = Some(id.clone());
        Ok(id)
    }

    /// At daemon start: listen if devices are enabled. A failure is logged, never fatal: the
    /// local socket works regardless.
    pub async fn start_if_enabled(self: &Arc<Self>) {
        if self.devices.store.access().enabled
            && let Err(e) = self.ensure_listening().await
        {
            tracing::warn!(%e, "device listener not started");
        }
    }

    /// Turns the listener on or off, now and for the next daemon.
    pub async fn set_access(self: &Arc<Self>, access: Access) -> anyhow::Result<()> {
        if !access.enabled {
            self.devices.store.set_access(access)?;
            self.devices.pairing.cancel();
            self.stop(&mut *self.listening.lock().await);
            return Ok(());
        }
        let before = self.devices.store.access();
        self.devices.store.set_access(access)?;
        if let Err(e) = self.ensure_listening().await {
            self.devices.store.set_access(before)?;
            return Err(e);
        }
        Ok(())
    }

    fn stop(&self, listening: &mut Option<Listening>) {
        if let Some(old) = listening.take() {
            old.task.abort();
            self.links.close(None);
            tracing::info!(addr = %old.addr, "no longer listening for paired devices");
        }
    }

    /// Starts the TLS listener on the configured port unless it runs there already. Fails
    /// while devices are off.
    pub async fn ensure_listening(self: &Arc<Self>) -> anyhow::Result<SocketAddr> {
        let access = self.devices.store.access();
        anyhow::ensure!(
            access.enabled,
            "devices may not connect; turn it on with `vett device enable`"
        );
        let mut listening = self.listening.lock().await;
        if let Some(on) = listening.as_ref()
            && on.port == access.port
            && !on.task.is_finished()
        {
            return Ok(on.addr);
        }
        let config = self.identity()?.server_config()?;
        let addr = SocketAddr::from(([0, 0, 0, 0], access.port));
        let tcp = tokio::net::TcpListener::bind(addr)
            .await
            .map_err(|e| anyhow::anyhow!("cannot listen for devices on {addr}: {e}"))?;
        let bound = tcp.local_addr()?;
        self.stop(&mut listening);
        let service = self
            .device_router()
            .into_make_service_with_connect_info::<ConnInfo>();
        let tls = TlsListener::new(tcp, config, self.links.clone());
        let task = tokio::spawn(async move {
            if let Err(e) = axum::serve(tls, service).await {
                tracing::error!(%e, "device listener stopped");
            }
        });
        tracing::info!(addr = %bound, "listening for paired devices");
        *listening = Some(Listening {
            addr: bound,
            port: access.port,
            task: task.abort_handle(),
        });
        Ok(bound)
    }

    /// Unpairs a device by id or unique name, and ends what it has open.
    pub fn revoke(&self, device: &str) -> std::io::Result<Option<Device>> {
        let gone = self.devices.store.revoke(device)?;
        if let Some(d) = &gone {
            self.links.close(Some(&d.id));
        }
        Ok(gone)
    }

    /// Routes for the local socket (the machine's own user).
    pub fn admin_routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route(routes::DEVICES_ACCESS, get(access).put(set_access))
            .route(routes::DEVICES_PAIRING, post(start_pairing))
            .route(routes::DEVICES, get(list))
            .route(routes::DEVICE, delete(revoke))
            .layer(middleware::map_response(crate::routes::add_version_header))
            .with_state(self.clone())
    }

    /// What the TLS listener serves.
    fn device_router(self: &Arc<Self>) -> Router {
        let pair = Router::new()
            .route(routes::DEVICES_PAIR, post(pair))
            .layer(DefaultBodyLimit::max(4 << 10))
            .layer(middleware::map_response(crate::routes::add_version_header))
            .with_state(self.clone());
        self.app
            .clone()
            .merge(pair)
            .layer(middleware::from_fn_with_state(self.clone(), check))
    }
}

/// The paired device behind `req`, whose connection is then its own.
fn sender(svc: &DeviceService, req: &Request) -> Option<Device> {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?;
    let ConnectInfo(ConnInfo(link)) = req.extensions().get::<ConnectInfo<ConnInfo>>()?;
    let device = svc.devices.store.authenticate(token)?;
    if !link.claim(&device.id) {
        return None;
    }
    // Revoked between the two: `revoke` may not have seen the connection as its own.
    svc.devices.store.authenticate(token)
}

/// Token and allowlist, before any handler.
async fn check(State(svc): State<Arc<DeviceService>>, mut req: Request, next: Next) -> Response {
    if req.method() == Method::POST && req.uri().path() == routes::DEVICES_PAIR {
        return next.run(req).await;
    }
    // 401 here, not `ErrorCode::Auth`'s status: that one means a forge login.
    let Some(device) = sender(&svc, &req) else {
        return fail(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Refused,
            vett_api::NOT_PAIRED,
        )
        .into_response();
    };
    let (path, query) = (req.uri().path(), req.uri().query());
    if !gate::allowed(device.scope, req.method(), path, query) {
        let why = if gate::allowed(Scope::Launch, req.method(), path, query) {
            "this device may only read; pair it with `vett device pair --write` to act"
        } else {
            "not available from a paired device"
        };
        return fail(StatusCode::FORBIDDEN, ErrorCode::Refused, why).into_response();
    }
    req.extensions_mut().insert(DeviceOrigin {
        name: device.name,
        scope: device.scope,
    });
    next.run(req).await
}

async fn access_dto(svc: &DeviceService) -> DeviceAccessDto {
    let access = svc.devices.store.access();
    let listening = svc.listening.lock().await;
    let addr = listening.as_ref().map(|on| on.addr);
    DeviceAccessDto {
        enabled: access.enabled,
        port: addr.map_or(access.port, |a| a.port()),
        addresses: addr.map(|a| local_addresses(a.port())).unwrap_or_default(),
    }
}

async fn access(State(svc): State<Arc<DeviceService>>) -> Json<DeviceAccessDto> {
    Json(access_dto(&svc).await)
}

async fn set_access(
    State(svc): State<Arc<DeviceService>>,
    Json(req): Json<DeviceAccessReq>,
) -> Result<Json<DeviceAccessDto>, Failure> {
    let port = req.port.unwrap_or(svc.devices.store.access().port);
    let access = Access {
        enabled: req.enabled,
        port,
    };
    svc.set_access(access).await.map_err(|e| {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        fail(status, ErrorCode::Unavailable, format!("{e:#}"))
    })?;
    Ok(Json(access_dto(&svc).await))
}

async fn start_pairing(
    State(svc): State<Arc<DeviceService>>,
    Json(req): Json<DevicePairingReq>,
) -> Result<Json<DevicePairingDto>, Failure> {
    let bound = svc.ensure_listening().await.map_err(|e| {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        fail(status, ErrorCode::Unavailable, format!("{e:#}"))
    })?;
    let fingerprint = svc.identity().map_err(|e| broken(&e))?.fingerprint_hex();
    let scope = Scope::from_flags(req.write, req.launch);
    let code = svc.devices.pairing.start(req.name, scope);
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
    let gone = svc.revoke(&id).map_err(|e| broken(&e))?;
    gone.map(|d| Json(dto(&d))).ok_or_else(|| {
        let why = format!("no paired device {id}");
        fail(StatusCode::NOT_FOUND, ErrorCode::NotFound, why)
    })
}

async fn pair(
    State(svc): State<Arc<DeviceService>>,
    Json(req): Json<DevicePairReq>,
) -> Result<Json<DevicePairedDto>, Failure> {
    let fingerprint = svc.identity().map_err(|e| broken(&e))?.fingerprint_hex();
    let opened = svc
        .devices
        .pairing
        .redeem(&req.proof, &fingerprint)
        .map_err(|e| fail(StatusCode::FORBIDDEN, ErrorCode::Refused, e.to_string()))?;
    let sent: String = req.device_name.trim().chars().take(60).collect();
    let name = opened
        .name
        .or(Some(sent).filter(|n| !n.is_empty()))
        .unwrap_or_else(|| "phone".to_string());
    let scope = opened.scope;
    let now = jiff::Timestamp::now().to_string();
    let added = svc.devices.store.add(&name, scope, now);
    let (device, token) = added.map_err(|e| broken(&e))?;
    tracing::info!(id = %device.id, name = %device.name, scope = scope.as_str(), "paired a device");
    Ok(Json(DevicePairedDto {
        device_id: device.id,
        token,
        proof: opened.proof,
        scope: scope.as_str().to_string(),
    }))
}

/// This machine's address on the network a phone is likely on, with `port`. A UDP socket
/// "connected" to a public address picks the outgoing interface without sending anything.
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
