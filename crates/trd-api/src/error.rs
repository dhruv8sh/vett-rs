use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Internal,
    Usage,
    Invalid,
    NotFound,
    Refused,
    Conflict,
    DependencyMissing,
    Auth,
    DaemonUnavailable,
    Unavailable,
    RateLimited,
}

impl ErrorCode {
    /// Process exit code for the CLI (spec §15.2).
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Internal => 1,
            Self::Usage | Self::Invalid => 2,
            Self::NotFound => 3,
            Self::Refused | Self::Conflict => 4,
            Self::DependencyMissing | Self::Auth => 5,
            Self::DaemonUnavailable => 6,
            Self::Unavailable | Self::RateLimited => 7,
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::Internal => 500,
            Self::Usage => 400,
            Self::Invalid => 422,
            Self::NotFound => 404,
            Self::Refused | Self::Conflict => 409,
            Self::DependencyMissing | Self::Auth => 424,
            Self::DaemonUnavailable | Self::Unavailable => 503,
            Self::RateLimited => 429,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl ErrorBody {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}
