//! The model proxy as the daemon's forwarder sees it (daemon-protocol.md,
//! Model proxy): its routes, its header, and the errors it makes itself.

use serde::{Deserialize, Serialize};

use crate::codes::ErrorCode;

/// The path of the model proxy's Anthropic messages route
/// (daemon-protocol.md, Model proxy).
pub const ANTHROPIC_MESSAGES_PATH: &str = "/v1/proxy/anthropic/v1/messages";
/// The path of its Anthropic token count route.
pub const ANTHROPIC_COUNT_TOKENS_PATH: &str = "/v1/proxy/anthropic/v1/messages/count_tokens";
/// The path of its OpenAI route.
pub const OPENAI_RESPONSES_PATH: &str = "/v1/proxy/openai/v1/responses";
/// The header that names the open turn a model call belongs to
/// (daemon-protocol.md, Forwarder).
pub const TURN_HEADER: &str = "x-nanode-turn";

/// The body of an error the model proxy makes itself (daemon-protocol.md,
/// Codes): the model provider's error envelope with Nanode's code added, so
/// the harness reads it as a provider error and Nanode's code survives.
///
/// ```json
/// { "type": "error", "error": { "type": "authentication_error", "message": "…", "code": "proxy_unauthorized" } }
/// ```
///
/// Errors the provider itself returns pass through unchanged and do not use
/// this type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProxyError {
    /// Always `"error"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The error.
    pub error: ModelProxyErrorInfo,
}

/// The `error` object of [`ModelProxyError`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProxyErrorInfo {
    /// The provider's error type for the HTTP status
    /// ([`ModelProxyError::provider_error_type`]).
    #[serde(rename = "type")]
    pub error_type: String,
    /// For people.
    pub message: String,
    /// Nanode's code.
    pub code: ErrorCode,
}

impl ModelProxyError {
    /// The body for an error answered with `status`.
    pub fn new(status: u16, code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            kind: "error".to_owned(),
            error: ModelProxyErrorInfo {
                error_type: Self::provider_error_type(status).to_owned(),
                message: message.into(),
                code: code.into(),
            },
        }
    }

    /// The provider's error type for an HTTP status, as the proxy uses it:
    /// 401 `authentication_error`, 403 `permission_error`, 400 and 413
    /// `invalid_request_error`, 402 `billing_error`, anything else
    /// `api_error`.
    pub fn provider_error_type(status: u16) -> &'static str {
        match status {
            400 | 413 => "invalid_request_error",
            401 => "authentication_error",
            402 => "billing_error",
            403 => "permission_error",
            _ => "api_error",
        }
    }
}
