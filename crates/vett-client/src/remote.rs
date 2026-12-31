//! The paired-device transport: TCP + TLS to a daemon's remote listener.
//!
//! There is no CA. The daemon's certificate is self-signed, and the client
//! accepts exactly the certificate whose SHA-256 fingerprint it stored at
//! pairing, whatever host name or address it was reached at. Every request
//! carries the device token as `Authorization: Bearer <token>`.

use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

/// A phone's network takes longer than a socket, but a person waits for it.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// Connecting, upgrading and the handshake of a model session.
pub(crate) const SESSION_TIMEOUT: Duration = Duration::from_secs(20);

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
        Self {
            connector: connector(Some(endpoint.fingerprint)),
            endpoint,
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

/// TLS 1.3 to a certificate pinned by fingerprint, or (`None`, pairing only)
/// to whichever certificate the daemon shows: pairing then proves it.
fn connector(pin: Option<[u8; 32]>) -> TlsConnector {
    let provider = Arc::new(provider());
    let verifier = Pinned {
        fingerprint: pin,
        provider: provider.clone(),
    };
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("ring supports TLS 1.3")
        .dangerous() // a pinned certificate instead of a CA: see `Pinned`
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

/// Accepts only the certificate pinned at pairing; signatures are still checked.
#[derive(Debug)]
struct Pinned {
    /// `None` while pairing: any certificate, which the pairing proofs bind.
    fingerprint: Option<[u8; 32]>,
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
        if self
            .fingerprint
            .is_none_or(|pin| fingerprint(end_entity.as_ref()) == pin)
        {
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

/// Why pairing failed, in words for the person holding the phone.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("cannot reach {addr}: {source}")]
    Connect {
        addr: String,
        source: std::io::Error,
    },
    #[error("the daemon refused the code: it is wrong or expired; run `vett device pair` again")]
    Refused,
    #[error(
        "the daemon could not prove it knows the code: someone may be intercepting this network"
    )]
    NotTheDaemon,
    #[error("unexpected answer from {addr}: {detail}")]
    Protocol { addr: String, detail: String },
}

/// Pairs with the daemon listening at `addr` using the code `vett device pair` showed.
/// Returns the endpoint to keep and the scope granted.
pub async fn pair(
    addr: &str,
    code: &str,
    device_name: &str,
) -> Result<(RemoteEndpoint, String), PairError> {
    pair_with(addr, code, None, device_name).await
}

/// [`pair`], refusing any certificate but `pin` when the link named one.
pub async fn pair_with(
    addr: &str,
    code: &str,
    pin: Option<[u8; 32]>,
    device_name: &str,
) -> Result<(RemoteEndpoint, String), PairError> {
    let answer = exchange(addr, code, pin, device_name);
    tokio::time::timeout(SESSION_TIMEOUT, answer)
        .await
        .map_err(|_| PairError::Connect {
            addr: addr.to_string(),
            source: std::io::Error::from(std::io::ErrorKind::TimedOut),
        })?
}

async fn exchange(
    addr: &str,
    code: &str,
    pin: Option<[u8; 32]>,
    device_name: &str,
) -> Result<(RemoteEndpoint, String), PairError> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let protocol = |detail: String| PairError::Protocol {
        addr: addr.to_string(),
        detail,
    };
    let connect = |source| PairError::Connect {
        addr: addr.to_string(),
        source,
    };
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| connect(std::io::Error::from(std::io::ErrorKind::TimedOut)))?
        .map_err(connect)?;
    let name = ServerName::try_from("vett.local").expect("valid DNS name");
    let mut tls = connector(pin).connect(name, tcp).await.map_err(connect)?;
    let cert = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .ok_or_else(|| protocol("no certificate".into()))?;
    let fp = fingerprint(cert.as_ref());
    let fp_hex = fingerprint_hex(&fp);
    let body = serde_json::to_vec(&vett_api::DevicePairReq {
        proof: vett_api::pair_proof(vett_api::ProofRole::Device, code, &fp_hex),
        device_name: device_name.to_string(),
    })
    .map_err(|e| protocol(e.to_string()))?;
    let head = format!(
        "POST {} HTTP/1.1\r\nHost: vett.local\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        vett_api::routes::DEVICES_PAIR,
        body.len()
    );
    tls.write_all(head.as_bytes()).await.map_err(connect)?;
    tls.write_all(&body).await.map_err(connect)?;
    let mut reply = Vec::new();
    // A daemon closing without TLS close_notify still sent its whole answer.
    if let Err(e) = tls.read_to_end(&mut reply).await
        && reply.is_empty()
    {
        return Err(connect(e));
    }
    let text = String::from_utf8_lossy(&reply);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| protocol("no HTTP answer".into()))?;
    let status = head.split_whitespace().nth(1).unwrap_or_default();
    match status {
        "200" => {}
        "403" => return Err(PairError::Refused),
        other => return Err(protocol(format!("HTTP {other}"))),
    }
    let paired: vett_api::DevicePairedDto =
        serde_json::from_str(body.trim()).map_err(|e| protocol(e.to_string()))?;
    if paired.proof != vett_api::pair_proof(vett_api::ProofRole::Daemon, code, &fp_hex) {
        return Err(PairError::NotTheDaemon);
    }
    Ok((
        RemoteEndpoint {
            addr: addr.to_string(),
            fingerprint: fp,
            token: paired.token,
        },
        paired.scope,
    ))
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
