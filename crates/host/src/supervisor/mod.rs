//! Supervisor state + control-socket protocol types (no FFI).

pub mod client;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Base directory for sandbox state: ~/.nanosandbox/sandboxes/{name}/
pub const SANDBOXES_DIR: &str = ".nanosandbox/sandboxes";

/// The nanosandbox state root: `$NANOSB_HOME` when set and non-empty, else
/// `~/.nanosandbox`. An empty `NANOSB_HOME` counts as unset (it would
/// otherwise make every state path relative to the working directory).
pub fn nanosb_home() -> PathBuf {
    nanosb_home_from(
        std::env::var("NANOSB_HOME").ok(),
        std::env::var("HOME").ok(),
    )
}

/// [`nanosb_home`] from the values of `NANOSB_HOME` and `HOME`.
pub fn nanosb_home_from(nanosb_home: Option<String>, home: Option<String>) -> PathBuf {
    if let Some(dir) = nanosb_home.filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(home.unwrap_or_else(|| "/tmp".to_string())).join(".nanosandbox")
}

/// Base directory for sandbox state: `<NANOSB_HOME>/sandboxes`.
pub fn sandboxes_root() -> PathBuf {
    nanosb_home().join("sandboxes")
}

/// Sandbox state as seen by the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Stopped,
    Error,
}

impl SandboxState {
    /// Whether the sandbox is live (`Starting`/`Running`), i.e. not terminal.
    pub fn is_active(self) -> bool {
        matches!(self, SandboxState::Starting | SandboxState::Running)
    }
}

/// Supervisor state persisted to `state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupervisorState {
    pub sandbox_name: String,
    pub state: SandboxState,
    pub pid: Option<i32>,
    pub exit_code: Option<i32>,
    pub started_at: String,
    pub config_hash: String,
    /// Unix epoch milliseconds when the sandbox reached a terminal state.
    #[serde(default)]
    pub exited_at_ms: Option<u64>,
    /// The supervisor process that owns this state. `reconcile` uses it to
    /// avoid finalizing a sandbox whose owner is still shutting it down.
    #[serde(default)]
    pub supervisor_pid: Option<i32>,
}

/// Request from a client to the supervisor.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    #[serde(rename_all = "snake_case")]
    Status {},
    #[serde(rename_all = "snake_case")]
    Stop { force: Option<bool> },
    #[serde(rename_all = "snake_case")]
    Attach {},
    #[serde(rename_all = "snake_case")]
    LogsFollow { tail: Option<usize> },
    #[serde(rename_all = "snake_case")]
    Ping {},
    /// Forward a guest port to the same host port via gvproxy (loopback).
    #[serde(rename_all = "snake_case")]
    ExposePort { port: u16 },
}

/// Response from the supervisor to a client.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    #[serde(rename_all = "snake_case")]
    Status {
        state: SandboxState,
        pid: Option<i32>,
        exit_code: Option<i32>,
        started_at: String,
        config_hash: String,
    },
    #[serde(rename_all = "snake_case")]
    Ok { version: String },
    #[serde(rename_all = "snake_case")]
    Error { message: String },
}

/// Frame sent to an attach client (output from VM).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachFrame {
    #[serde(rename_all = "snake_case")]
    Output { data: String },
    #[serde(rename_all = "snake_case")]
    Exit { code: i32 },
}

/// Frame received from an attach client (input to VM).
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachInput {
    #[serde(rename_all = "snake_case")]
    Input { data: String },
    #[serde(rename_all = "snake_case")]
    Resize { cols: u16, rows: u16 },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_nanosb_home_counts_as_unset() {
        let home = Some("/home/u".to_string());
        assert_eq!(
            nanosb_home_from(Some(String::new()), home.clone()),
            PathBuf::from("/home/u/.nanosandbox")
        );
        assert_eq!(
            nanosb_home_from(None, home.clone()),
            PathBuf::from("/home/u/.nanosandbox")
        );
        assert_eq!(
            nanosb_home_from(Some("/state".into()), home),
            PathBuf::from("/state")
        );
        assert_eq!(
            nanosb_home_from(None, None),
            PathBuf::from("/tmp/.nanosandbox")
        );
    }

    #[test]
    fn control_request_expose_port_round_trips() {
        let req = ControlRequest::ExposePort { port: 1455 };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""type":"expose_port""#));
        assert!(json.contains(r#""port":1455"#));
        let back: ControlRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, ControlRequest::ExposePort { port: 1455 }));
    }
}
