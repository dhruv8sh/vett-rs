use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use vett_api::{ErrorBody, ErrorCode, ErrorEnvelope};
use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_paths::PathsError;

use crate::config::ConfigError;
use crate::lock::LockError;

#[derive(Debug)]
pub struct ApiError(pub ErrorBody);

impl ApiError {
    pub fn usage(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::Usage, message))
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::NotFound, message))
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::Invalid, message))
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self(ErrorBody::internal(message))
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self(ErrorBody::new(ErrorCode::Unavailable, message))
    }
    /// A primitive's or script's error, as the REST error it corresponds to.
    pub fn from_prim(e: &vett_engine::PrimError) -> Self {
        use vett_engine::ErrKind;
        let code = match e.kind {
            ErrKind::InvalidArgs => ErrorCode::Invalid,
            ErrKind::NotFound => ErrorCode::NotFound,
            ErrKind::Denied | ErrKind::NeedsConfirmation => ErrorCode::Refused,
            ErrKind::Conflict => ErrorCode::Conflict,
            ErrKind::Unavailable | ErrKind::Timeout | ErrKind::Budget | ErrKind::External => {
                ErrorCode::Unavailable
            }
            _ => ErrorCode::Internal,
        };
        Self(ErrorBody::new(code, e.message.to_string()))
    }
}

pub fn port_code(kind: PortErrorKind) -> ErrorCode {
    match kind {
        PortErrorKind::NotFound => ErrorCode::NotFound,
        PortErrorKind::Missing => ErrorCode::DependencyMissing,
        PortErrorKind::Unavailable => ErrorCode::Unavailable,
        PortErrorKind::Auth => ErrorCode::Auth,
        PortErrorKind::Conflict => ErrorCode::Conflict,
        PortErrorKind::Invalid => ErrorCode::Invalid,
        PortErrorKind::RateLimited => ErrorCode::RateLimited,
        PortErrorKind::Internal => ErrorCode::Internal,
    }
}

pub fn port_body(e: PortError) -> ErrorBody {
    ErrorBody {
        code: port_code(e.kind),
        message: e.message,
        hint: e.hint,
    }
}

impl From<CoreError> for ApiError {
    fn from(e: CoreError) -> Self {
        Self(match e {
            CoreError::Port(p) => port_body(p),
            CoreError::NotFound { what } => {
                ErrorBody::new(ErrorCode::NotFound, format!("{what} not found"))
            }
            CoreError::Invalid { message, hint } => ErrorBody {
                code: ErrorCode::Invalid,
                message,
                hint,
            },
            CoreError::Conflict { message, hint } => ErrorBody {
                code: ErrorCode::Conflict,
                message,
                hint,
            },
            CoreError::Refused { message, hint } => ErrorBody {
                code: ErrorCode::Refused,
                message,
                hint,
            },
            e @ CoreError::InvalidTransition { .. } => {
                ErrorBody::new(ErrorCode::Refused, e.to_string())
            }
        })
    }
}

impl From<PortError> for ApiError {
    fn from(e: PortError) -> Self {
        Self(port_body(e))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorEnvelope { error: self.0 })).into_response()
    }
}

/// The error envelope for a daemon that failed to start (or stopped with an error), keeping
/// the code and hint of the root cause: a bad config file or a database written by a newer
/// vett is `invalid`, a second instance is `conflict`.
pub fn startup_error_body(e: &anyhow::Error) -> ErrorBody {
    if let Some(LockError::AlreadyRunning { .. }) = e.downcast_ref::<LockError>() {
        return ErrorBody::new(ErrorCode::Conflict, e.to_string())
            .with_hint("stop it with `vett daemon stop`");
    }
    if let Some(config) = e.downcast_ref::<ConfigError>() {
        return ErrorBody::new(ErrorCode::Invalid, config.to_string())
            .with_hint("fix the file, or move it aside to use the defaults");
    }
    if let Some(port) = e.downcast_ref::<PortError>() {
        return port_body(port.clone());
    }
    if let Some(paths) = e.downcast_ref::<PathsError>() {
        return ErrorBody::new(ErrorCode::Invalid, paths.to_string()).with_hint(paths.hint());
    }
    ErrorBody::internal(format!("{e:#}"))
}
