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
    /// The sandbox is stopped, but its project work could not be saved, so
    /// nothing was removed. The app offers to go on and keep the clone.
    SaveFailed,
    /// The sandbox's work is on its own disk alone (Windows' isolated
    /// workspace): nothing was removed. The app offers Start, or Remove and
    /// lose its work.
    UnsavedWork,
    /// As `UnsavedWork`, for what saving again does not change (a commit that
    /// fails, a repository inside the project, names git refuses, a start
    /// that fails): the app offers no Save and remove.
    UnsavedWorkStuck,
    /// The sandbox works on its own disk and its last save was complete, which
    /// never brings what git ignores: nothing was removed. The app says what
    /// was saved and offers Remove anyway.
    SavedWork,
    /// Another sandbox writes to the home volume a new one would get, and only one
    /// can. The app offers a copy or an empty home.
    HomeInUse,
    /// The connected helper does not advertise the capability a call needs.
    Unsupported,
    /// What the app sent can't be used (a value of the wrong form, text an
    /// action refuses): the message says what.
    InvalidInput,
    /// What was asked got no answer: it may have been done.
    NoAnswer,
    /// It isn't any more as the person saw it, so nothing was done.
    Changed,
    /// The request asked for again is finished: the next try is a new one.
    RequestOver,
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

    /// `e` from a call on **`sandbox`'s own control socket** (not the
    /// helper's). That socket exists only while the sandbox runs, so a
    /// connect or transport failure there means the sandbox is not running —
    /// a `Conflict` ("`<sandbox>` is not running: `<why>`"), never
    /// `RuntimeUnavailable`, which stays for the helper socket (the
    /// `From<nanosb_client::Error>` mapping). Anything else maps as usual.
    pub fn from_sandbox(sandbox: &str, why: &str, e: nanosb_client::Error) -> Self {
        use nanosb_client::Error;
        let not_running = match &e {
            Error::Connect(_) | Error::Io(_) => true,
            Error::Protocol(p) => p.code == nanosb_protocol::ErrorCode::Transport,
            _ => false,
        };
        if not_running {
            eprintln!("nanosb-desktop: {sandbox}'s socket: {e}");
            return Self::new(
                ApiErrorCode::Conflict,
                format!("{sandbox} is not running: {why}"),
            );
        }
        e.into()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sandbox_socket_that_does_not_answer_is_not_a_runtime_outage() {
        let why = "its terminal opens only while it runs";
        for e in [
            nanosb_client::Error::Connect("/h/sandboxes/web/control.sock: No such file".into()),
            nanosb_client::Error::Io(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
        ] {
            let api = ApiError::from_sandbox("web", why, e);
            assert_eq!(api.code, ApiErrorCode::Conflict);
            assert_eq!(
                api.message,
                "web is not running: its terminal opens only while it runs"
            );
        }
        // The helper's socket keeps its meaning.
        let helper: ApiError = nanosb_client::Error::Connect("helper.sock".into()).into();
        assert_eq!(helper.code, ApiErrorCode::RuntimeUnavailable);
        // Other failures on the sandbox socket map as usual.
        let other =
            ApiError::from_sandbox("web", why, nanosb_client::Error::Unexpected("frame".into()));
        assert_eq!(other.code, ApiErrorCode::Internal);
    }
}
