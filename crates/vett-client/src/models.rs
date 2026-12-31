//! The tab-model protocol client (`vett-models.sock`): a sender for requests and a stream
//! of server messages. See `vett_protocol` for the messages.

use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::{Mutex, mpsc};
use vett_protocol::framing::{LineDecoder, encode_line};
use vett_protocol::{
    ActionRequest, Catalogue, ClientInfo, ClientMsg, Confirm, Diagnostic, Hello, ServerMsg, TabId,
    Welcome,
};

/// The longest line accepted either way (the server's limit).
pub const MAX_LINE: usize = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error("cannot reach the daemon's model socket: {0}")]
    Io(#[from] std::io::Error),
    #[error("the daemon refused the session: {0}")]
    Refused(String),
    #[error("the daemon closed the session during the handshake")]
    Closed,
    #[error("bad message from the daemon: {0}")]
    Protocol(String),
}

/// Sends requests. Cheap to clone.
#[derive(Clone)]
pub struct ModelSender {
    wr: Arc<Mutex<Box<dyn AsyncWrite + Send + Unpin>>>,
}

impl ModelSender {
    async fn send(&self, msg: &ClientMsg) -> Result<(), ModelError> {
        let line = encode_line(msg, MAX_LINE).map_err(|e| ModelError::Protocol(e.to_string()))?;
        let mut wr = self.wr.lock().await;
        wr.write_all(&line).await?;
        // Over TLS a written line may still sit in a buffer.
        wr.flush().await?;
        Ok(())
    }

    pub async fn subscribe(&self, tab: TabId) -> Result<(), ModelError> {
        self.send(&ClientMsg::Subscribe { tab }).await
    }

    pub async fn unsubscribe(&self, tab: TabId) -> Result<(), ModelError> {
        self.send(&ClientMsg::Unsubscribe { tab }).await
    }

    /// Asks for a fresh snapshot (after a delta gap).
    pub async fn resync(&self, tab: TabId) -> Result<(), ModelError> {
        self.send(&ClientMsg::Resync { tab }).await
    }

    /// Asks the daemon to rerun the tab's source now.
    pub async fn refresh(&self, tab: TabId) -> Result<(), ModelError> {
        self.send(&ClientMsg::Refresh { tab }).await
    }

    pub async fn action(&self, req: ActionRequest) -> Result<(), ModelError> {
        self.send(&ClientMsg::Action(req)).await
    }

    pub async fn confirm(&self, c: Confirm) -> Result<(), ModelError> {
        self.send(&ClientMsg::Confirm(c)).await
    }

    pub async fn ping(&self, nonce: u64) -> Result<(), ModelError> {
        self.send(&ClientMsg::Ping { nonce }).await
    }
}

/// An open session: what the handshake returned, a sender, and the message stream.
pub struct ModelSession {
    pub welcome: Welcome,
    pub catalogue: Catalogue,
    pub diagnostics: Vec<Diagnostic>,
    pub sender: ModelSender,
    /// Every later server message; ends when the connection does.
    pub messages: mpsc::Receiver<ServerMsg>,
}

/// Connects to `socket` and runs the handshake.
pub async fn connect(socket: &Path, client: ClientInfo) -> Result<ModelSession, ModelError> {
    open(UnixStream::connect(socket).await?, client).await
}

/// Runs the handshake on `stream`.
pub async fn open<S>(stream: S, client: ClientInfo) -> Result<ModelSession, ModelError>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, wr) = tokio::io::split(stream);
    let sender = ModelSender {
        wr: Arc::new(Mutex::new(Box::new(wr))),
    };
    sender.send(&ClientMsg::Hello(Hello::new(client))).await?;
    let (tx, mut messages) = mpsc::channel(1024);
    tokio::spawn(async move {
        let mut dec = LineDecoder::new(MAX_LINE);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let read = tokio::select! {
                read = rd.read(&mut buf) => read,
                // Nobody listens: let the connection go now, not at its next message.
                () = tx.closed() => return,
            };
            let n = match read {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            dec.push(&buf[..n]);
            while let Some(m) = dec.next_msg::<ServerMsg>() {
                // A line this build cannot read is skipped, not fatal.
                if let Ok(m) = m
                    && tx.send(m).await.is_err()
                {
                    return;
                }
            }
        }
    });
    let welcome = match messages.recv().await.ok_or(ModelError::Closed)? {
        ServerMsg::Welcome(w) => w,
        ServerMsg::Error(e) => return Err(ModelError::Refused(e.message)),
        other => {
            return Err(ModelError::Protocol(format!(
                "expected welcome, got {other:?}"
            )));
        }
    };
    welcome
        .check()
        .map_err(|e| ModelError::Refused(e.to_string()))?;
    let catalogue = match messages.recv().await.ok_or(ModelError::Closed)? {
        ServerMsg::Catalogue(c) => c,
        other => {
            return Err(ModelError::Protocol(format!(
                "expected catalogue, got {other:?}"
            )));
        }
    };
    let diagnostics = match messages.recv().await.ok_or(ModelError::Closed)? {
        ServerMsg::Diagnostics { diagnostics } => diagnostics,
        other => {
            return Err(ModelError::Protocol(format!(
                "expected diagnostics, got {other:?}"
            )));
        }
    };
    Ok(ModelSession {
        welcome,
        catalogue,
        diagnostics,
        sender,
        messages,
    })
}
