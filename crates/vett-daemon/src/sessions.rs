//! The agent sessions' socket: `vett-sessions.sock`, same-user peers only. `vett-session`
//! speaks its protocol; each connection has a thread.

use std::sync::Arc;

use tokio::net::{UnixListener, UnixStream};
use vett_session::host::Host;

/// Accepts connections until `shutdown` turns true.
pub async fn serve(
    listener: UnixListener,
    host: Arc<Host>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let uid = rustix::process::getuid().as_raw();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => match stream.peer_cred() {
                    Ok(c) if c.uid() == uid => {
                        if let Err(e) = connect(stream, host.clone()) {
                            tracing::warn!(%e, "cannot serve an agent session's client");
                        }
                    }
                    Ok(c) => {
                        tracing::warn!(uid = c.uid(), "rejected a session client of another user");
                    }
                    Err(e) => tracing::warn!(%e, "peer credential check failed"),
                },
                Err(e) => {
                    tracing::warn!(%e, "session socket accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            },
            _ = shutdown.changed() => if *shutdown.borrow() { return },
        }
    }
}

fn connect(stream: UnixStream, host: Arc<Host>) -> std::io::Result<()> {
    let stream = stream.into_std()?;
    stream.set_nonblocking(false)?;
    let thread = std::thread::Builder::new().name("vett-session".into());
    thread.spawn(move || host.serve(stream)).map(drop)
}
