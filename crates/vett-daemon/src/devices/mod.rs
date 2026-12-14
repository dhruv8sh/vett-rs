//! Paired devices (the phone client): who may use the daemon's TLS listener.
//!
//! See `docs/superpowers/specs/2026-12-13-vett-remote-pairing-design.md`.
//! Everything here is off unless `[devices] enabled = true`; the Unix socket
//! and its same-uid check are unaffected.

pub mod gate;
pub mod listener;
pub mod pairing;
pub mod service;
pub mod store;
pub mod tls;

use std::path::Path;

pub use pairing::{Opened, Pairing, PairingError};
pub use service::DeviceService;
pub use store::{Device, DeviceStore, Scope};

/// Set on every request that came in through the device listener: which paired
/// device sent it. Handlers record it as the origin of what they start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceOrigin {
    pub name: String,
}

/// Paired devices and the pairing in progress, if any.
pub struct Devices {
    pub store: DeviceStore,
    pub pairing: Pairing,
}

impl Devices {
    /// Opens the store in `dir`. A store that cannot be read is replaced by one
    /// that refuses every token and every pairing (fail closed), and the
    /// problem is logged, so a broken file never keeps the daemon from starting.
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

/// `n` bytes from the OS's CSPRNG, as lowercase hex.
pub(crate) fn random_hex(n: usize) -> String {
    use std::fmt::Write;
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("the OS random number generator works");
    bytes.iter().fold(String::with_capacity(n * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub(crate) fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    Sha256::digest(text.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}
