//! Errors of the client API, in the one shape client-protocol.md gives:
//! `{"error": {"code", "message"}}` with the code's HTTP status.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use nanode_proto::ErrorCode;
use nanode_proto::client::ErrorResponse;

/// An error the API answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// The stable code.
    pub code: ErrorCode,
    /// For people.
    pub message: String,
}

impl ApiError {
    /// An error with this code and message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// 400 `invalid_request`.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidRequest, message)
    }

    /// 404 `thread_not_found`: no such thread, or another user's.
    pub fn thread_not_found() -> Self {
        Self::new(ErrorCode::ThreadNotFound, "No such thread.")
    }

    /// 404 `not_found`: no such route.
    pub fn route_not_found() -> Self {
        Self::new(ErrorCode::NotFound, "No such route.")
    }

    /// 401 `unauthorized`.
    pub fn unauthorized() -> Self {
        Self::new(ErrorCode::Unauthorized, "Missing, invalid or expired token.")
    }

    /// 403 `not_allowed`: a valid token for a user the operator does not
    /// let use the service.
    pub fn not_allowed() -> Self {
        Self::new(ErrorCode::NotAllowed, "This account may not use this service.")
    }

    /// 409 `thread_deleting`.
    pub fn thread_deleting() -> Self {
        Self::new(ErrorCode::ThreadDeleting, "The thread is being deleted.")
    }

    /// 409 `thread_not_active`: what was asked needs a running machine.
    pub fn thread_not_active() -> Self {
        Self::new(ErrorCode::ThreadNotActive, "The thread is not active.")
    }

    /// 503 `unavailable`: worth asking again later.
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unavailable, message)
    }

    /// 500 `internal`. The cause goes to the log, not to the client.
    pub fn internal() -> Self {
        Self::new(ErrorCode::Internal, "Internal error.")
    }

    /// The HTTP status of the code.
    pub fn status(&self) -> StatusCode {
        self.code
            .client_http_status()
            .and_then(|s| StatusCode::from_u16(s).ok())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

impl From<crate::store::StoreError> for ApiError {
    fn from(e: crate::store::StoreError) -> Self {
        tracing::error!(error = %e, "store error");
        Self::unavailable("The service cannot answer now; retry later.")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        (status, axum::Json(ErrorResponse::new(self.code, self.message))).into_response()
    }
}

/// The result type of API handlers.
pub type ApiResult<T> = Result<T, ApiError>;
