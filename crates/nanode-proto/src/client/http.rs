//! Request and response bodies of the client HTTP API (client-protocol.md,
//! HTTP API). Query strings have structs too, for the server's extractor.

mod account;
mod files;
mod github;
mod models;
mod threads;

use serde::{Deserialize, Serialize};

use crate::codes::ErrorCode;
use crate::common::ErrorInfo;

pub use account::*;
pub use files::*;
pub use github::*;
pub use models::*;
pub use threads::*;

/// Every API error: `{"error": {"code", "message"}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorResponse {
    /// The error.
    pub error: ErrorInfo,
}

impl ErrorResponse {
    /// An error body with this code and message.
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        Self {
            error: ErrorInfo::new(code, message),
        }
    }
}

/// `GET /healthz`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// Always true.
    pub ok: bool,
    /// The server's version.
    pub version: String,
}
