use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use trd_api::{ErrorBody, ErrorCode, ErrorEnvelope};
use trd_core::error::{CoreError, PortError, PortErrorKind};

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
