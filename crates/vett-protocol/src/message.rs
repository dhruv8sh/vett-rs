//! Top-level messages in each direction.

use serde::{Deserialize, Serialize};

use crate::action::{ActionRequest, ActionResponse, Confirm};
use crate::catalogue::Catalogue;
use crate::delta::ModelDelta;
use crate::diagnostic::Diagnostic;
use crate::model::{ModelSnapshot, TabId};
use crate::version::{Hello, Incompatible, Welcome};

/// Client to server. Tagged by `"type"`.
///
/// A message whose `type` this build does not know decodes as [`ClientMsg::Unknown`]; the
/// server answers [`ErrorCode::UnknownMessage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ClientMsg {
    /// Open the session. Must be first.
    Hello(Hello),
    /// Start receiving a tab's data: the server sends a [`ServerMsg::Snapshot`], then
    /// [`ServerMsg::Delta`]s.
    Subscribe {
        /// The tab.
        tab: TabId,
    },
    /// Stop receiving a tab's data.
    Unsubscribe {
        /// The tab.
        tab: TabId,
    },
    /// Ask for a fresh snapshot (after [`DeltaError::Gap`](crate::DeltaError::Gap)).
    Resync {
        /// The tab.
        tab: TabId,
    },
    /// Rerun the tab's source now (a person asked); deltas follow as usual.
    Refresh {
        /// The tab.
        tab: TabId,
    },
    /// Run an action.
    Action(ActionRequest),
    /// Run a confirmed action.
    Confirm(Confirm),
    /// Liveness check; the server answers [`ServerMsg::Pong`] with the same nonce.
    Ping {
        /// Echoed back.
        #[serde(default)]
        nonce: u64,
    },
    /// A message type this build does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// Server to client. Tagged by `"type"`.
///
/// A message whose `type` this build does not know decodes as [`ServerMsg::Unknown`];
/// clients ignore it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ServerMsg {
    /// The handshake succeeded.
    Welcome(Welcome),
    /// The tab catalogue.
    Catalogue(Catalogue),
    /// A tab's full state.
    Snapshot(ModelSnapshot),
    /// A change to a tab's state.
    Delta(ModelDelta),
    /// The answer to an action.
    ActionResponse(ActionResponse),
    /// A daemon event (e.g. `"pr.updated"`) views may react to.
    Event {
        /// Event kind, dotted.
        kind: String,
        /// Event data.
        #[serde(default)]
        payload: serde_json::Value,
    },
    /// The current package diagnostics (replaces earlier ones).
    Diagnostics {
        /// All of them.
        diagnostics: Vec<Diagnostic>,
    },
    /// The answer to [`ClientMsg::Ping`].
    Pong {
        /// The ping's nonce.
        #[serde(default)]
        nonce: u64,
    },
    /// A protocol-level error.
    Error(ProtocolError),
    /// A message type this build does not know. Never sent.
    #[serde(other)]
    Unknown,
}

/// Why the server rejected a message. Unknown codes decode as [`ErrorCode::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode {
    /// The client's protocol version is unsupported; the server closes the connection.
    IncompatibleVersion,
    /// A message came before `hello`, or `hello` came twice.
    HandshakeRequired,
    /// The line was not a valid message.
    BadRequest,
    /// The message type is unknown.
    UnknownMessage,
    /// No such tab.
    UnknownTab,
    /// The tab has no view for the client's surface.
    UnsupportedSurface,
    /// A bug or failure on the server.
    Internal,
    /// Any code this build does not know.
    #[serde(other)]
    Other,
}

/// A protocol-level error. Action failures use [`ActionOutcome::Failed`](crate::ActionOutcome::Failed) instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct ProtocolError {
    /// Machine-readable reason.
    pub code: ErrorCode,
    /// Human-readable detail.
    pub message: String,
    /// The tab concerned, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabId>,
}

impl ProtocolError {
    /// An error without a tab.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ProtocolError {
            code,
            message: message.into(),
            tab: None,
        }
    }
}

impl From<Incompatible> for ProtocolError {
    fn from(e: Incompatible) -> Self {
        ProtocolError::new(ErrorCode::IncompatibleVersion, e.to_string())
    }
}
