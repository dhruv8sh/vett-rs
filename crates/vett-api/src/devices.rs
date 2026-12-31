//! Paired devices: the phone client's access over the daemon's TLS listener.
//!
//! Pairing proves both ends to each other without a CA. `vett device pair`
//! shows the listener's address and a one-time code of [`CODE_DIGITS`]
//! digits. The phone connects over TLS, accepts the certificate it is shown,
//! and sends [`pair_proof`] of the code over *that* certificate's fingerprint.
//! The daemon checks it against its own certificate (a man in the middle
//! presents another one, so its proof cannot match) and answers with a token
//! and its own proof, which the phone checks before trusting the answer. A
//! [`PairLink`](crate::PairLink) carries the address, the code and the fingerprint as one line.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The default port of the device listener.
pub const DEFAULT_PORT: u16 = 7643;
/// Digits in a pairing code: 16, about 53 bits, typed on a keypad.
pub const CODE_DIGITS: usize = 16;

/// Who computes a pairing proof: the two ends must differ, so one end's proof
/// cannot be echoed back as the other's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofRole {
    Device,
    Daemon,
}

/// `SHA-256("vett-pair-v1" | role | code | fingerprint)`, lowercase hex.
/// `code` is the digits only; `fingerprint_hex` is the certificate's SHA-256.
pub fn pair_proof(role: ProofRole, code: &str, fingerprint_hex: &str) -> String {
    use std::fmt::Write;
    let role = match role {
        ProofRole::Device => "device",
        ProofRole::Daemon => "daemon",
    };
    let digest = Sha256::new()
        .chain_update(b"vett-pair-v1\0")
        .chain_update(role.as_bytes())
        .chain_update(b"\0")
        .chain_update(normalize_code(code).as_bytes())
        .chain_update(b"\0")
        .chain_update(fingerprint_hex.to_ascii_lowercase().as_bytes())
        .finalize();
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The code's digits, without the spaces or dashes it is shown with.
pub fn normalize_code(code: &str) -> String {
    code.chars().filter(char::is_ascii_digit).collect()
}

/// A code as shown: `1234 5678 9012 3456`.
pub fn group_code(code: &str) -> String {
    let digits: Vec<char> = normalize_code(code).chars().collect();
    digits
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What a device that is not paired (any more) is told.
pub const NOT_PAIRED: &str = "this device is not paired; pair it again";

/// `PUT /v1/devices/access` (local socket): turn the device listener on or off.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceAccessReq {
    pub enabled: bool,
    /// Where to listen instead of the port it had.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// Whether paired devices may connect, and where.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAccessDto {
    pub enabled: bool,
    pub port: u16,
    /// `host:port` addresses the listener is likely reachable at, best first; none while off.
    #[serde(default)]
    pub addresses: Vec<String>,
}

/// `POST /v1/devices/pairing` (local socket): open pairing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DevicePairingReq {
    /// What to call the device; else the name the device sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Let the device run actions and commands that change something, not only read.
    #[serde(default)]
    pub write: bool,
    /// Also let the device start coding agents on this computer (reviews, drafts). Implies
    /// `write`.
    #[serde(default)]
    pub launch: bool,
}

/// What a device needs to pair, as `vett device pair` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairingDto {
    /// One-time code of [`CODE_DIGITS`] digits, valid for `expires_in_secs`.
    pub code: String,
    pub expires_in_secs: u64,
    /// `host:port` addresses the listener is likely reachable at, best first.
    pub addresses: Vec<String>,
    /// SHA-256 of the listener's certificate, lowercase hex.
    pub fingerprint: String,
}

/// `POST /v1/devices/pair` (device listener, no token yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairReq {
    /// [`pair_proof`] by the device, over the certificate it was shown.
    pub proof: String,
    /// The device's own name for itself, e.g. its model.
    #[serde(default)]
    pub device_name: String,
}

/// The answer to a successful pairing. The token is shown only here.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairedDto {
    pub device_id: String,
    pub token: String,
    /// [`pair_proof`] by the daemon: the device checks it before keeping the token.
    pub proof: String,
    /// `read`, `write` or `launch`.
    pub scope: String,
}

impl std::fmt::Debug for DevicePairedDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevicePairedDto")
            .field("device_id", &self.device_id)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// A paired device, as `vett device list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceDto {
    pub id: String,
    pub name: String,
    /// `read`, `write` or `launch`.
    pub scope: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proofs_bind_role_code_and_certificate() {
        let p = pair_proof(ProofRole::Device, "1234 5678", "AB");
        assert_eq!(p.len(), 64);
        assert_eq!(p, pair_proof(ProofRole::Device, "12345678", "ab"));
        assert_ne!(p, pair_proof(ProofRole::Daemon, "12345678", "ab"));
        assert_ne!(p, pair_proof(ProofRole::Device, "12345679", "ab"));
        assert_ne!(p, pair_proof(ProofRole::Device, "12345678", "ac"));
    }

    #[test]
    fn codes_are_grouped_for_reading() {
        assert_eq!(group_code("1234567890123456"), "1234 5678 9012 3456");
        assert_eq!(normalize_code("1234-5678 90"), "1234567890");
    }

    #[test]
    fn debug_hides_the_token() {
        let d = DevicePairedDto {
            device_id: "d".into(),
            token: "s3cret".into(),
            proof: String::new(),
            scope: "read".into(),
        };
        assert!(!format!("{d:?}").contains("s3cret"));
    }
}
