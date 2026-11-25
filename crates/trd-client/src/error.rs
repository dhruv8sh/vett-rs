use std::path::PathBuf;

use trd_api::{ErrorBody, ErrorCode};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("cannot reach the trd daemon at {}: {reason}", socket.display())]
    DaemonUnavailable {
        socket: PathBuf,
        reason: String,
        hint: Option<String>,
    },
    #[error("{}", .0.message)]
    Api(ErrorBody),
    #[error("unexpected response from the daemon: {0}")]
    Protocol(String),
}

impl ClientError {
    pub fn body(&self) -> ErrorBody {
        match self {
            Self::DaemonUnavailable { hint, .. } => {
                ErrorBody::new(ErrorCode::DaemonUnavailable, self.to_string()).with_hint(
                    hint.as_deref()
                        .unwrap_or("start it with `trd daemon --detach`, or read the daemon log"),
                )
            }
            Self::Api(body) => body.clone(),
            Self::Protocol(message) => ErrorBody::internal(message.clone()),
        }
    }
}

impl From<ClientError> for ErrorBody {
    fn from(e: ClientError) -> Self {
        e.body()
    }
}
