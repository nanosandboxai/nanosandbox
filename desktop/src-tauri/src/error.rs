//! The one error type every IPC command returns. Serialized to the WebView as
//! `{ code, message }` so the UI can branch on `code` without parsing text.

use serde::Serialize;
use ts_rs::TS;

/// Stable, UI-facing error classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ApiErrorCode {
    /// No helper is reachable and none could be started.
    RuntimeUnavailable,
    /// A helper is reachable but speaks an unsupported protocol version.
    RuntimeIncompatible,
    NotFound,
    Conflict,
    /// The connected helper does not advertise the capability a call needs.
    Unsupported,
    Internal,
}

/// An error returned from an IPC command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ApiError {
    pub code: ApiErrorCode,
    pub message: String,
}

impl ApiError {
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn runtime_unavailable(message: impl Into<String>) -> Self {
        Self::new(ApiErrorCode::RuntimeUnavailable, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ApiErrorCode::Internal, message)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl From<nanosb_client::Error> for ApiError {
    fn from(e: nanosb_client::Error) -> Self {
        use nanosb_client::Error;
        use nanosb_protocol::ErrorCode as P;
        let code = match &e {
            Error::Connect(_) | Error::Io(_) | Error::Timeout(_) => {
                ApiErrorCode::RuntimeUnavailable
            }
            Error::Unsupported(_) => ApiErrorCode::Unsupported,
            Error::Protocol(p) => match p.code {
                P::NotFound => ApiErrorCode::NotFound,
                P::InvalidState => ApiErrorCode::Conflict,
                P::Unsupported => ApiErrorCode::Unsupported,
                P::IncompatibleVersion => ApiErrorCode::RuntimeIncompatible,
                P::Transport | P::Timeout => ApiErrorCode::RuntimeUnavailable,
                _ => ApiErrorCode::Internal,
            },
            Error::Unexpected(_) => ApiErrorCode::Internal,
        };
        Self::new(code, e.to_string())
    }
}
