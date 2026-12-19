use serde::{Deserialize, Serialize};

/// Error categories. Unknown names (from a newer daemon) decode as [`ErrorCode::Unknown`].
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case", from = "String")]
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
    /// A build run by the CLI ended unsuccessfully (never sent by the daemon).
    BuildFailed,
    /// The user pressed Ctrl-C while the CLI waited on a build (never sent by the daemon).
    Interrupted,
    /// A code this version of vett does not know.
    Unknown,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 14] = [
        Self::Internal,
        Self::Usage,
        Self::Invalid,
        Self::NotFound,
        Self::Refused,
        Self::Conflict,
        Self::DependencyMissing,
        Self::Auth,
        Self::DaemonUnavailable,
        Self::Unavailable,
        Self::RateLimited,
        Self::BuildFailed,
        Self::Interrupted,
        Self::Unknown,
    ];

    /// The wire name (matches the serde name).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::Usage => "usage",
            Self::Invalid => "invalid",
            Self::NotFound => "not_found",
            Self::Refused => "refused",
            Self::Conflict => "conflict",
            Self::DependencyMissing => "dependency_missing",
            Self::Auth => "auth",
            Self::DaemonUnavailable => "daemon_unavailable",
            Self::Unavailable => "unavailable",
            Self::RateLimited => "rate_limited",
            Self::BuildFailed => "build_failed",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    /// Process exit code for the CLI (spec §15.2).
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Internal | Self::Unknown => 1,
            Self::Usage | Self::Invalid => 2,
            Self::NotFound => 3,
            Self::Refused | Self::Conflict => 4,
            Self::DependencyMissing | Self::Auth => 5,
            Self::DaemonUnavailable => 6,
            Self::Unavailable | Self::RateLimited => 7,
            Self::BuildFailed => 10,
            Self::Interrupted => 130,
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::Internal | Self::Unknown => 500,
            Self::Usage | Self::Interrupted => 400,
            Self::Invalid | Self::BuildFailed => 422,
            Self::NotFound => 404,
            Self::Refused | Self::Conflict => 409,
            Self::DependencyMissing | Self::Auth => 424,
            Self::DaemonUnavailable | Self::Unavailable => 503,
            Self::RateLimited => 429,
        }
    }
}

impl From<String> for ErrorCode {
    fn from(name: String) -> Self {
        Self::ALL
            .into_iter()
            .find(|code| code.as_str() == name)
            .unwrap_or(Self::Unknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}
