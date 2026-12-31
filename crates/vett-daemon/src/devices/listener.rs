//! TCP + TLS for axum, with a cap on connections at once and a way to end a device's.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use futures::task::AtomicWaker;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::Sleep;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

/// Connections served at once; more wait in the kernel's accept queue.
pub const MAX_CONNECTIONS: usize = 32;
/// A client that has not finished the TLS handshake by then is dropped.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A connection that has not shown a paired device's token by then is dropped.
const TOKEN_TIMEOUT: Duration = Duration::from_secs(20);

/// One connection, for ending it from elsewhere.
#[derive(Debug, Default)]
pub struct Link {
    device: OnceLock<String>,
    closed: AtomicBool,
    reading: AtomicWaker,
    writing: AtomicWaker,
}

impl Link {
    /// The connection is `device`'s from now on. `false` when it is another one's already.
    pub fn claim(&self, device: &str) -> bool {
        self.device.get_or_init(|| device.to_owned()) == device
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.reading.wake();
        self.writing.wake();
    }

    fn check(&self) -> io::Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::ConnectionAborted));
        }
        Ok(())
    }
}

/// The open connections, whatever they carry (requests, event streams, model sessions).
#[derive(Debug, Clone, Default)]
pub struct Links(Arc<Mutex<Vec<Weak<Link>>>>);

impl Links {
    fn open(&self) -> Arc<Link> {
        let link = Arc::new(Link::default());
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|l| l.strong_count() > 0);
        all.push(Arc::downgrade(&link));
        link
    }

    /// Ends `device`'s connections, or everybody's.
    pub fn close(&self, device: Option<&str>) {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for link in all.iter().filter_map(Weak::upgrade) {
            if device.is_none() || link.device.get().map(String::as_str) == device {
                link.close();
            }
        }
    }
}

/// A request's connection.
#[derive(Debug, Clone)]
pub struct ConnInfo(pub Arc<Link>);

impl Connected<IncomingStream<'_, TlsListener>> for ConnInfo {
    fn connect_info(stream: IncomingStream<'_, TlsListener>) -> Self {
        Self(stream.io().link.clone())
    }
}

type Shaken = Option<(Conn, SocketAddr)>;

pub struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
    slots: Arc<Semaphore>,
    links: Links,
    /// Handshakes run beside each other, so a slow client holds up nobody.
    handshakes: JoinSet<Shaken>,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, config: Arc<rustls::ServerConfig>, links: Links) -> Self {
        Self {
            tcp,
            acceptor: TlsAcceptor::from(config),
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            links,
            handshakes: JoinSet::new(),
        }
    }
}

async fn handshake(
    acceptor: TlsAcceptor,
    tcp: TcpStream,
    addr: SocketAddr,
    slot: OwnedSemaphorePermit,
    link: Arc<Link>,
) -> Shaken {
    let _ = tcp.set_nodelay(true);
    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
        Ok(Ok(stream)) => {
            let conn = Conn {
                stream,
                link,
                token_by: Box::pin(tokio::time::sleep(TOKEN_TIMEOUT)),
                _slot: slot,
            };
            return Some((conn, addr));
        }
        Ok(Err(e)) => tracing::debug!(%e, %addr, "device listener: TLS handshake failed"),
        Err(_) => tracing::debug!(%addr, "device listener: TLS handshake timed out"),
    }
    None
}

/// A TLS stream holding one of the listener's slots until dropped.
pub struct Conn {
    stream: TlsStream<TcpStream>,
    link: Arc<Link>,
    token_by: Pin<Box<Sleep>>,
    _slot: OwnedSemaphorePermit,
}

impl axum::serve::Listener for TlsListener {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let slots = self.slots.clone();
            let tcp = &self.tcp;
            let next = async move {
                let slot = slots.acquire_owned().await.expect("never closed");
                (tcp.accept().await, slot)
            };
            tokio::select! {
                Some(done) = self.handshakes.join_next() => {
                    if let Ok(Some(accepted)) = done {
                        return accepted;
                    }
                }
                (accepted, slot) = next => match accepted {
                    Ok((tcp, addr)) => {
                        let link = self.links.open();
                        let acceptor = self.acceptor.clone();
                        self.handshakes.spawn(handshake(acceptor, tcp, addr, slot, link));
                    }
                    Err(e) => {
                        tracing::warn!(%e, "device listener: accept failed");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                },
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

impl AsyncRead for Conn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.link.reading.register(cx.waker());
        self.link.check()?;
        if self.link.device.get().is_none() && self.token_by.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::from(io::ErrorKind::TimedOut)));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.link.writing.register(cx.waker());
        self.link.check()?;
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.link.writing.register(cx.waker());
        self.link.check()?;
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
