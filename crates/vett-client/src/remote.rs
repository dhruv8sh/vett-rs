//! The paired-device transport: TCP + TLS to a daemon's remote listener.
//!
//! There is no CA. The daemon's certificate is self-signed, and the client
//! accepts exactly the certificate whose SHA-256 fingerprint it stored at
//! pairing, whatever host name or address it was reached at. Every request
//! carries the device token as `Authorization: Bearer <token>`.
//! See `docs/superpowers/specs/2026-12-13-vett-remote-pairing-design.md`.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// Where a paired daemon is and how to prove who we are to it.
#[derive(Clone, PartialEq, Eq)]
pub struct RemoteEndpoint {
    /// `host:port`, e.g. `192.168.1.20:7643`.
    pub addr: String,
    /// SHA-256 of the daemon certificate's DER, from pairing.
    pub fingerprint: [u8; 32],
    /// The device token the daemon gave at pairing.
    pub token: String,
}

impl std::fmt::Debug for RemoteEndpoint {
    // The token is a credential: never in logs or error output.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteEndpoint")
            .field("addr", &self.addr)
            .field("fingerprint", &fingerprint_hex(&self.fingerprint))
            .finish_non_exhaustive()
    }
}

/// SHA-256 of a certificate's DER bytes: what pairing pins.
pub fn fingerprint(cert_der: &[u8]) -> [u8; 32] {
    Sha256::digest(cert_der).into()
}

/// Lowercase hex, 64 characters.
pub fn fingerprint_hex(fingerprint: &[u8; 32]) -> String {
    use std::fmt::Write;
    fingerprint
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Parses [`fingerprint_hex`]'s output (either case; `:` separators allowed).
pub fn parse_fingerprint(text: &str) -> Option<[u8; 32]> {
    let hex: Vec<u8> = text.bytes().filter(|b| *b != b':').collect();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (byte, pair) in out.iter_mut().zip(hex.chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

pub(crate) struct Remote {
    pub(crate) endpoint: RemoteEndpoint,
    connector: TlsConnector,
}

impl std::fmt::Debug for Remote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.endpoint.fmt(f)
    }
}

/// `ring`, not `aws-lc-rs`: it cross-compiles to Android without cmake or a C
/// toolchain beyond the NDK. rustls marks it deprecated only because it lacks
/// post-quantum key exchange; TLS 1.3 with it is still sound.
#[allow(deprecated)]
pub(crate) fn provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl Remote {
    pub(crate) fn new(endpoint: RemoteEndpoint) -> Self {
        let provider = Arc::new(provider());
        let verifier = Pinned {
            fingerprint: endpoint.fingerprint,
            provider: provider.clone(),
        };
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("ring supports TLS 1.3")
            .dangerous() // a pinned certificate instead of a CA: see `Pinned`
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        Self {
            endpoint,
            connector: TlsConnector::from(Arc::new(config)),
        }
    }

    pub(crate) async fn connect(&self) -> std::io::Result<TlsStream<TcpStream>> {
        let tcp = TcpStream::connect(&self.endpoint.addr).await?;
        tcp.set_nodelay(true)?;
        // The name is not checked (see `Pinned`), only sent as SNI.
        let name = ServerName::try_from("vett.local").expect("valid DNS name");
        self.connector.connect(name, tcp).await
    }

    pub(crate) fn authorization(&self) -> String {
        format!("Bearer {}", self.endpoint.token)
    }
}

/// Accepts only the certificate pinned at pairing; signatures are still checked.
#[derive(Debug)]
struct Pinned {
    fingerprint: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint(end_entity.as_ref()) == self.fingerprint {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(
                "the daemon's certificate is not the one paired with; pair again if it was rotated"
                    .into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_hex_round_trips() {
        let fp = fingerprint(b"cert");
        let hex = fingerprint_hex(&fp);
        assert_eq!(hex.len(), 64);
        assert_eq!(parse_fingerprint(&hex), Some(fp));
        assert_eq!(parse_fingerprint(&hex.to_uppercase()), Some(fp));
        let colons: Vec<String> = hex
            .as_bytes()
            .chunks(2)
            .map(|c| String::from_utf8(c.to_vec()).unwrap())
            .collect();
        assert_eq!(parse_fingerprint(&colons.join(":")), Some(fp));
        assert_eq!(parse_fingerprint("abc"), None);
        assert_eq!(parse_fingerprint(&"zz".repeat(32)), None);
    }

    #[test]
    fn debug_hides_the_token() {
        let endpoint = RemoteEndpoint {
            addr: "h:1".into(),
            fingerprint: [0; 32],
            token: "s3cret".into(),
        };
        assert!(!format!("{endpoint:?}").contains("s3cret"));
    }
}
