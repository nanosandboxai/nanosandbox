//! Supervisor state + control-socket protocol types (no FFI).

pub mod client;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Base directory for sandbox state: ~/.nanosandbox/sandboxes/{name}/
pub const SANDBOXES_DIR: &str = ".nanosandbox/sandboxes";

/// The nanosandbox state root: `$NANOSB_HOME` when set, else `~/.nanosandbox`.
pub fn nanosb_home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

/// Base directory for sandbox state: `<NANOSB_HOME>/sandboxes`.
pub fn sandboxes_root() -> PathBuf {
    nanosb_home().join("sandboxes")
}

/// Where `monitor.keep: true` activity logs go when their sandbox is removed.
pub fn kept_activity_root() -> PathBuf {
    nanosb_home().join("monitor").join("kept")
}

/// Remove a sandbox directory. If its `config.json` sets `monitor.keep`,
/// the `activity/` log is first moved to
/// `<NANOSB_HOME>/monitor/kept/<sandbox>-<unix ms>/` (activity-monitoring
/// design §7) and that path is returned.
pub fn remove_sandbox_dir(dir: &std::path::Path) -> std::io::Result<Option<PathBuf>> {
    let kept = keep_activity(dir, &kept_activity_root())?;
    std::fs::remove_dir_all(dir)?;
    Ok(kept)
}

fn keep_activity(
    dir: &std::path::Path,
    root: &std::path::Path,
) -> std::io::Result<Option<PathBuf>> {
    let keep = std::fs::read(dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|c| c.get("monitor")?.get("keep")?.as_bool())
        .unwrap_or(false);
    let activity = dir.join("activity");
    if !keep || !activity.is_dir() {
        return Ok(None);
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sandbox".into());
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::fs::create_dir_all(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
    }
    let dest = root.join(format!("{name}-{ms}"));
    // Same filesystem (both under NANOSB_HOME): a rename, never a copy.
    std::fs::rename(&activity, &dest)?;
    Ok(Some(dest))
}

#[cfg(test)]
mod keep_tests {
    use super::keep_activity;

    #[test]
    fn keep_moves_the_activity_log_out_and_otherwise_leaves_it() {
        let base = std::env::temp_dir().join(format!("nanosb-keep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("kept");
        let sb = base.join("box");
        std::fs::create_dir_all(sb.join("activity")).unwrap();
        std::fs::write(sb.join("activity/activity.jsonl"), b"{}").unwrap();
        std::fs::write(sb.join("config.json"), br#"{"monitor":{"keep":false}}"#).unwrap();
        assert_eq!(keep_activity(&sb, &root).unwrap(), None);
        assert!(sb.join("activity").is_dir());
        std::fs::write(
            sb.join("config.json"),
            br#"{"monitor":{"enabled":true,"keep":true}}"#,
        )
        .unwrap();
        let kept = keep_activity(&sb, &root).unwrap().unwrap();
        assert!(kept.starts_with(&root));
        assert!(kept
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("box-"));
        assert!(kept.join("activity.jsonl").is_file());
        assert!(!sb.join("activity").exists());
        // No config or no activity: nothing to keep.
        assert_eq!(keep_activity(&base.join("none"), &root).unwrap(), None);
        let _ = std::fs::remove_dir_all(&base);
    }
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
    /// True once the in-guest exec agent answered a handshake on the exec
    /// socket (not merely once the socket exists). Additive: older state
    /// files read as `false` (epic #288, TTY-4 #292).
    #[serde(default)]
    pub exec_ready: bool,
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
    fn control_request_expose_port_round_trips() {
        let req = ControlRequest::ExposePort { port: 1455 };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""type":"expose_port""#));
        assert!(json.contains(r#""port":1455"#));
        let back: ControlRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, ControlRequest::ExposePort { port: 1455 }));
    }
}
