use std::path::PathBuf;

use vett_api::{ErrorBody, ErrorCode};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot reach the vett daemon at {}: {reason}", socket.display())]
    DaemonUnavailable {
        socket: PathBuf,
        reason: String,
        hint: Option<String>,
    },
    #[error("{}", .0.message)]
    Api(ErrorBody),
    /// The daemon does not know a route this client uses: it is an older build.
    #[error("the running daemon is older than this trd; run `vett daemon stop` and retry ({0})")]
    DaemonOlder(String),
    #[error("unexpected response from the daemon: {0}")]
    Protocol(String),
}

impl ClientError {
    pub fn body(&self) -> ErrorBody {
        match self {
            Self::DaemonUnavailable { hint, .. } => {
                ErrorBody::new(ErrorCode::DaemonUnavailable, self.to_string()).with_hint(
                    hint.as_deref()
                        .unwrap_or("start it with `vett daemon --detach`, or read the daemon log"),
                )
            }
            Self::Api(body) => body.clone(),
            Self::DaemonOlder(_) => ErrorBody::new(ErrorCode::NotFound, self.to_string())
                .with_hint("run `vett daemon stop` and retry"),
            Self::Protocol(message) => ErrorBody::internal(message.clone()),
        }
    }
}

impl From<ClientError> for ErrorBody {
    fn from(e: ClientError) -> Self {
        e.body()
    }
}
