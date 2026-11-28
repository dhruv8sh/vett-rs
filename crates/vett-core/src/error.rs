use serde::{Deserialize, Serialize};

/// Category of an adapter failure, independent of which tool failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortErrorKind {
    NotFound,
    /// A required external tool is not installed.
    Missing,
    /// A host or service could not be reached, or timed out.
    Unavailable,
    Auth,
    Conflict,
    Invalid,
    RateLimited,
    Internal,
}

/// Error returned by every port. `hint` is shown to the user verbatim.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[error("{message}")]
pub struct PortError {
    pub kind: PortErrorKind,
    pub message: String,
    pub hint: Option<String>,
}

impl PortError {
    pub fn new(kind: PortErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(PortErrorKind::Internal, message)
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Error returned by application services.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Port(#[from] PortError),
    #[error("{what} not found")]
    NotFound { what: String },
    #[error("{message}")]
    Invalid {
        message: String,
        hint: Option<String>,
    },
    #[error("{message}")]
    Conflict {
        message: String,
        hint: Option<String>,
    },
    /// Not done now, by policy (e.g. the daily cost cap); the user can change that.
    #[error("{message}")]
    Refused {
        message: String,
        hint: Option<String>,
    },
    #[error("cannot move {what} from {from} to {to}")]
    InvalidTransition {
        what: String,
        from: String,
        to: String,
    },
}

pub type CoreResult<T> = Result<T, CoreError>;
