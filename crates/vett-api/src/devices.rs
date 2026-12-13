//! Paired devices: the phone client's access over the daemon's TLS listener.

use serde::{Deserialize, Serialize};

/// The default port of the device listener.
pub const DEFAULT_PORT: u16 = 7643;

/// `POST /v1/devices/pairing` (local socket): open pairing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DevicePairingReq {
    /// What to call the device; else the name the device sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// What a device needs to pair: shown as a QR code by `vett device pair`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairingDto {
    /// One-time code, valid for `expires_in_secs`.
    pub code: String,
    pub expires_in_secs: u64,
    /// `host:port` addresses the listener is likely reachable at, best first.
    pub addresses: Vec<String>,
    /// SHA-256 of the listener's certificate, lowercase hex.
    pub fingerprint: String,
}

impl DevicePairingDto {
    /// The `vett://pair?...` link a QR code carries, for the first address.
    pub fn link(&self) -> Option<String> {
        let addr = self.addresses.first()?;
        Some(format!(
            "vett://pair?addr={}&fp={}&code={}",
            percent_encoding::utf8_percent_encode(addr, percent_encoding::NON_ALPHANUMERIC),
            self.fingerprint,
            self.code
        ))
    }
}

/// `POST /v1/devices/pair` (device listener, no token yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairReq {
    pub code: String,
    /// The device's own name for itself, e.g. its model.
    #[serde(default)]
    pub device_name: String,
}

/// The answer to a successful pairing. The token is shown only here.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePairedDto {
    pub device_id: String,
    pub token: String,
}

impl std::fmt::Debug for DevicePairedDto {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DevicePairedDto")
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

/// A paired device, as `vett device list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceDto {
    pub id: String,
    pub name: String,
    /// `read`.
    pub scope: String,
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_encodes_the_address() {
        let p = DevicePairingDto {
            code: "c0de".into(),
            expires_in_secs: 300,
            addresses: vec!["192.168.1.2:7643".into()],
            fingerprint: "ab".into(),
        };
        assert_eq!(
            p.link().unwrap(),
            "vett://pair?addr=192%2E168%2E1%2E2%3A7643&fp=ab&code=c0de"
        );
        assert_eq!(
            DevicePairingDto {
                addresses: vec![],
                ..p
            }
            .link(),
            None
        );
    }

    #[test]
    fn debug_hides_the_token() {
        let d = DevicePairedDto {
            device_id: "d".into(),
            token: "s3cret".into(),
        };
        assert!(!format!("{d:?}").contains("s3cret"));
    }
}
