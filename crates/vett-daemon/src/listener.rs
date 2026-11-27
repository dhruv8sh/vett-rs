use std::io;
use std::time::Duration;

use tokio::net::unix::SocketAddr;
use tokio::net::{UnixListener, UnixStream};

/// Accepts only connections whose peer runs as the same user as the daemon.
pub struct PeerCheckedListener {
    inner: UnixListener,
    uid: u32,
}

impl PeerCheckedListener {
    pub fn new(inner: UnixListener) -> Self {
        Self {
            inner,
            uid: rustix::process::getuid().as_raw(),
        }
    }
}

impl axum::serve::Listener for PeerCheckedListener {
    type Io = UnixStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.inner.accept().await {
                Ok((stream, addr)) => match stream.peer_cred() {
                    Ok(cred) if cred.uid() == self.uid => return (stream, addr),
                    Ok(cred) => {
                        tracing::warn!(uid = cred.uid(), "rejected connection from another user");
                    }
                    Err(e) => tracing::warn!(%e, "peer credential check failed"),
                },
                Err(e) => {
                    tracing::warn!(%e, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.inner.local_addr()
    }
}
