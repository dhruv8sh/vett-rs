//! Paired devices (the phone app): who may use the daemon's TLS listener.
//!
//! Nothing listens on the network until `vett device enable`; the Unix sockets and their
//! same-user check are unaffected. A device pairs with a one-time code, pins the listener's
//! certificate and then shows its token on every request. What it may do is its [`Scope`],
//! chosen at the computer when pairing: [`gate`] holds each request to a fixed list of
//! routes, and everything a package does for it is held to the scope's
//! [`Reach`], so a read-only device cannot change anything through a view's command either.

pub mod gate;
pub mod listener;
pub mod models;
pub mod pairing;
pub mod service;
pub mod store;
pub mod tls;

use std::convert::Infallible;
use std::path::Path;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use vett_engine::Reach;

pub use models::device_app;
pub use pairing::{Opened, Pairing, PairingError};
pub use service::DeviceService;
pub use store::{Access, Device, DeviceStore, Scope};

/// Set on every request that came in through the device listener: which paired device sent
/// it and what it may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceOrigin {
    pub name: String,
    pub scope: Scope,
}

/// How far a request may reach: a device's scope, or everything for the local socket.
#[derive(Debug, Clone, Copy)]
pub struct Asker(pub Reach);

impl<S: Sync> FromRequestParts<S> for Asker {
    type Rejection = Infallible;

    fn from_request_parts(
        parts: &mut Parts,
        _: &S,
    ) -> impl Future<Output = Result<Self, Infallible>> + Send {
        let device = parts.extensions.get::<DeviceOrigin>();
        let reach = device.map_or(Reach::Everything, |d| d.scope.reach());
        std::future::ready(Ok(Self(reach)))
    }
}

/// Paired devices and the pairing in progress, if any.
pub struct Devices {
    pub store: DeviceStore,
    pub pairing: Pairing,
}

impl Devices {
    /// Opens the store in `dir`. A store that cannot be read is replaced by one that refuses
    /// every token and every pairing (fail closed), and the problem is logged, so a broken
    /// file never keeps the daemon from starting.
    pub fn open(dir: &Path) -> Self {
        let store = DeviceStore::open(dir).unwrap_or_else(|e| {
            tracing::error!(%e, dir = %dir.display(), "paired devices unavailable");
            DeviceStore::refusing(dir)
        });
        Self {
            store,
            pairing: Pairing::default(),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let out = String::with_capacity(bytes.len() * 2);
    bytes.iter().fold(out, |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `n` bytes from the OS's CSPRNG, as lowercase hex.
pub(crate) fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("the OS random number generator works");
    hex(&bytes)
}

pub(crate) fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(text.as_bytes()))
}
