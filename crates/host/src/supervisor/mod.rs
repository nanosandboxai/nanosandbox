//! Supervisor state + control-socket protocol types (no FFI).

pub mod boot;
pub mod client;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Base directory for sandbox state: ~/.nanosandbox/sandboxes/{name}/
pub const SANDBOXES_DIR: &str = ".nanosandbox/sandboxes";

/// The nanosandbox state root: `$NANOSB_HOME` when set and non-empty, else
/// `~/.nanosandbox`. An empty `NANOSB_HOME` counts as unset (it would
/// otherwise make every state path relative to the working directory).
pub fn nanosb_home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

/// [`nanosb_home`]'s Unix rule from explicit values of `NANOSB_HOME` and
/// `HOME` (Windows uses `%USERPROFILE%` instead of `HOME`; see
/// [`nanosb_platform::sys::nanosb_home`]).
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
    /// The boot phase while `Starting` ([`boot`] lists the ids); `None` once
    /// `Running` or terminal, and in a `state.json` from before boot phases.
    /// Omitted from the file when `None`, so older readers see no change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<BootProgress>,
    /// Why a start failed (a terminal `error` state written while the
    /// sandbox was still starting): the boot phase that failed and the
    /// reason, e.g. the VM's last log lines when it exited before its guest
    /// exec agent answered. Omitted from the file when `None`, so older
    /// readers see no change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<StartFailure>,
    /// True once the in-guest exec agent answered a handshake on the exec
    /// socket (not merely once the socket exists). Additive: older state
    /// files read as `false` (epic #288, TTY-4 #292).
    #[serde(default)]
    pub exec_ready: bool,
}

/// A failed start (`state.json` `failure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartFailure {
    /// The boot phase id that failed ([`boot::PHASES`]).
    pub phase: String,
    /// Why, in the runtime's words (one or more lines).
    pub reason: String,
}

impl SupervisorState {
    /// What a front door says when this state ends a start: the recorded
    /// failure's reason, else a pointer to `supervisor.log`.
    pub fn start_failure_message(&self) -> String {
        match &self.failure {
            Some(f) => format!("sandbox failed to start: {}", f.reason),
            None => format!(
                "sandbox failed to start (state: {:?}; see supervisor.log)",
                self.state
            ),
        }
    }
}

/// A `Starting` sandbox's current boot phase (`state.json` `boot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootProgress {
    /// Stable phase id ([`boot::PHASES`]).
    pub phase: String,
    /// Detail, e.g. `cached` or `pulling <ref> 45/120 MB` for `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When the phase started (rfc3339).
    pub phase_started_at: String,
    /// Image pull bytes so far (`image`, while layers download).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_done: Option<u64>,
    /// Image pull bytes in all (`image`, while layers download).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_total: Option<u64>,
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

    fn state(boot: Option<BootProgress>) -> SupervisorState {
        SupervisorState {
            sandbox_name: "a".into(),
            state: SandboxState::Starting,
            pid: None,
            exit_code: None,
            started_at: "t0".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: Some(7),
            boot,
            failure: None,
            exec_ready: false,
        }
    }

    #[test]
    fn state_round_trips_with_and_without_boot() {
        let plain = state(None);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("boot"), "no boot key when None: {json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            plain
        );

        let booting = state(Some(BootProgress {
            phase: boot::IMAGE.into(),
            detail: Some("pulling alpine 1/3 MB".into()),
            phase_started_at: "t1".into(),
            bytes_done: Some(1),
            bytes_total: Some(3),
        }));
        let json = serde_json::to_string(&booting).unwrap();
        assert!(json.contains(r#""phase":"image""#), "{json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            booting
        );
    }

    #[test]
    fn a_state_json_from_before_boot_phases_loads() {
        let old = r#"{"sandbox_name":"a","state":"starting","pid":null,"exit_code":null,"started_at":"t0","config_hash":"h"}"#;
        let s: SupervisorState = serde_json::from_str(old).unwrap();
        assert_eq!(s.boot, None);
        // A minimal boot (no detail / bytes) loads too.
        let minimal = r#"{"sandbox_name":"a","state":"starting","pid":null,"exit_code":null,"started_at":"t0","config_hash":"h","boot":{"phase":"vm","phase_started_at":"t2"}}"#;
        let s: SupervisorState = serde_json::from_str(minimal).unwrap();
        assert_eq!(s.boot.unwrap().phase, "vm");
    }

    #[test]
    fn a_failed_start_round_trips_and_names_its_reason() {
        let mut failed = state(None);
        failed.state = SandboxState::Error;
        failed.failure = Some(StartFailure {
            phase: boot::GUEST.into(),
            reason: "the VM exited before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(),
        });
        let json = serde_json::to_string(&failed).unwrap();
        assert!(json.contains(r#""failure":{"phase":"guest""#), "{json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            failed
        );
        assert!(failed
            .start_failure_message()
            .ends_with("Couldn't find or load libkrunfw.5.dylib"));
        // Without a recorded failure: no `failure` key, the log is named.
        let plain = state(None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("failure"));
        assert!(plain.start_failure_message().contains("supervisor.log"));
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
