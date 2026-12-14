//! The paired-device transport against a TLS server on loopback.
#![cfg(feature = "remote")]
// ring, as in the client: deprecated only for lacking post-quantum key exchange.
#![allow(deprecated)]

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, extract::State};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use vett_api::{HealthDto, routes};
use vett_client::{Client, ClientError, RemoteEndpoint, fingerprint};

struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let Ok((tcp, addr)) = self.tcp.accept().await else {
                continue;
            };
            // A client refusing our certificate fails here; keep serving others.
            if let Ok(tls) = self.acceptor.accept(tcp).await {
                return (tls, addr);
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

/// Serves `/v1/health` over TLS; returns the address, the cert fingerprint and
/// the `Authorization` headers the server saw.
async fn serve() -> (String, [u8; 32], Arc<Mutex<Vec<String>>>) {
    let cert = rcgen::generate_simple_self_signed(vec!["vett.local".to_string()]).unwrap();
    let der: CertificateDer<'static> = cert.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der.clone()], key)
    .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            routes::HEALTH,
            get(
                |State(seen): State<Arc<Mutex<Vec<String>>>>, headers: HeaderMap| async move {
                    if let Some(auth) = headers.get("authorization") {
                        seen.lock()
                            .unwrap()
                            .push(auth.to_str().unwrap().to_string());
                    }
                    Json(HealthDto {
                        ok: true,
                        version: "9.9.9".into(),
                        pid: 1,
                    })
                },
            ),
        )
        .with_state(seen.clone());
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap().to_string();
    let listener = TlsListener {
        tcp,
        acceptor: TlsAcceptor::from(Arc::new(config)),
    };
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, fingerprint(der.as_ref()), seen)
}

#[tokio::test]
async fn talks_tls_to_the_pinned_certificate_with_the_token() {
    let (addr, fp, seen) = serve().await;
    let client = Client::remote(RemoteEndpoint {
        addr,
        fingerprint: fp,
        token: "tok".into(),
    });
    let health: HealthDto = client.get(routes::HEALTH).await.unwrap();
    assert_eq!(health.version, "9.9.9");
    assert_eq!(*seen.lock().unwrap(), ["Bearer tok"]);
}

#[tokio::test]
async fn refuses_a_certificate_other_than_the_pinned_one() {
    let (addr, mut fp, seen) = serve().await;
    fp[0] ^= 1;
    let client = Client::remote(RemoteEndpoint {
        addr: addr.clone(),
        fingerprint: fp,
        token: "tok".into(),
    });
    let err = client.get::<HealthDto>(routes::HEALTH).await.unwrap_err();
    let ClientError::DaemonUnavailable { socket, reason, .. } = err else {
        panic!("{err:?}")
    };
    assert_eq!(socket.display().to_string(), format!("vett+tls://{addr}"));
    assert!(reason.contains("not the one paired with"), "{reason}");
    assert!(
        seen.lock().unwrap().is_empty(),
        "no request may reach the server"
    );
}

#[tokio::test]
async fn nothing_listening_is_unavailable() {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap().to_string();
    drop(tcp);
    let client = Client::remote(RemoteEndpoint {
        addr,
        fingerprint: [0; 32],
        token: "t".into(),
    });
    let err = client.get::<HealthDto>(routes::HEALTH).await.unwrap_err();
    assert!(
        matches!(err, ClientError::DaemonUnavailable { .. }),
        "{err:?}"
    );
}
