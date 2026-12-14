//! The daemon's self-signed certificate for the device listener: made once,
//! kept as `cert.der` and `key.der` (0600) in the devices directory. Devices
//! pin its SHA-256 fingerprint at pairing.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

pub struct Identity {
    pub cert: CertificateDer<'static>,
    key: Vec<u8>,
}

impl Identity {
    /// Loads the identity in `dir`, making one on first use.
    pub fn load_or_create(dir: &Path) -> io::Result<Self> {
        let (cert_path, key_path) = (dir.join("cert.der"), dir.join("key.der"));
        match (fs::read(&cert_path), fs::read(&key_path)) {
            (Ok(cert), Ok(key)) => Ok(Self {
                cert: CertificateDer::from(cert),
                key,
            }),
            (Err(e), _) | (_, Err(e)) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => {
                let made = rcgen::generate_simple_self_signed(vec!["vett.local".to_string()])
                    .map_err(io::Error::other)?;
                let key = made.signing_key.serialize_der();
                let cert = made.cert.der().to_vec();
                write_private(&key_path, &key)?;
                write_private(&cert_path, &cert)?;
                tracing::info!("made the device listener's certificate");
                Ok(Self {
                    cert: CertificateDer::from(cert),
                    key,
                })
            }
        }
    }

    /// What devices pin: SHA-256 of the certificate, lowercase hex.
    pub fn fingerprint_hex(&self) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        Sha256::digest(self.cert.as_ref())
            .iter()
            .fold(String::with_capacity(64), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            })
    }

    /// TLS 1.3 only; no client certificates (devices prove themselves with tokens).
    pub fn server_config(&self) -> io::Result<Arc<rustls::ServerConfig>> {
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key.clone()));
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(vec![self.cert.clone()], key)
            .map_err(io::Error::other)?;
        Ok(Arc::new(config))
    }
}

/// `ring`, matching `vett-client`'s `remote` feature (deprecated by rustls only
/// for lacking post-quantum key exchange).
#[allow(deprecated)]
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn made_once_then_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let first = Identity::load_or_create(dir.path()).unwrap();
        let again = Identity::load_or_create(dir.path()).unwrap();
        assert_eq!(first.fingerprint_hex(), again.fingerprint_hex());
        assert_eq!(first.fingerprint_hex().len(), 64);
        first.server_config().unwrap();
        let mode = fs::metadata(dir.path().join("key.der"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
