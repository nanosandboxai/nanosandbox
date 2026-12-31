//! IPC data-transfer types. Every type here derives `TS` and is exported to
//! `desktop/src/ipc/bindings/` (by `cargo test -p nanosb-desktop`) so the
//! WebView's types cannot drift from the Rust side.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::ApiError;
use crate::runtime_mgr::RuntimeStatus;

/// Event name carrying a [`RuntimeUpdate`] whenever the helper status changes.
pub const RUNTIME_EVENT: &str = "app://runtime";

/// Event name carrying a [`SandboxesPatch`] whenever the sandbox list changes.
pub const SANDBOXES_EVENT: &str = "app://sandboxes";
/// Event name carrying a [`MetricsEvent`] for each subscribed sandbox.
pub const METRICS_EVENT: &str = "app://metrics";

/// Event name carrying an [`McpAuthStatus`] whenever an MCP server's
/// sign-in changes (or a sign-in starts).
pub const MCP_AUTH_EVENT: &str = "app://mcp-auth";
/// Event name carrying the [`crate::mcp_broker::BrokerNotes`] once the MCP
/// sign-in proxy's start ended (started or failed; the notes may be empty).
pub const MCP_BROKER_EVENT: &str = "app://mcp-broker";

/// The sign-in state of one OAuth MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpAuthState {
    /// The app's sign-in proxy is still starting (at launch): read again
    /// on `app://mcp-broker`, which goes out once the start ended.
    Starting,
    SignedOut,
    /// The browser is open; the app waits for it (5 min at most).
    SigningIn,
    SignedIn,
    /// The server no longer accepts the sign-in: sign in again.
    Expired,
    /// The sign-in is kept, but refreshing it failed (`error` says why,
    /// e.g. the network was down): trying again may work.
    RefreshFailed,
    /// The sign-in can't be used (`error` says why), or the app's proxy
    /// isn't running.
    Error,
}

/// One OAuth MCP server's sign-in, by store entry id (never a token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpAuthStatus {
    pub id: String,
    pub state: McpAuthState,
    /// When the access token runs out (Unix ms; it is refreshed before).
    #[ts(type = "number | null")]
    pub expires_ms: Option<u64>,
    pub error: Option<String>,
}

impl McpAuthStatus {
    pub fn signing_in(id: &str) -> Self {
        Self {
            id: id.to_string(),
            state: McpAuthState::SigningIn,
            expires_ms: None,
            error: None,
        }
    }

    pub fn starting(id: &str) -> Self {
        Self {
            id: id.to_string(),
            state: McpAuthState::Starting,
            expires_ms: None,
            error: None,
        }
    }

    pub fn error(id: &str, message: impl Into<String>) -> Self {
        Self {
            id: id.to_string(),
            state: McpAuthState::Error,
            expires_ms: None,
            error: Some(message.into()),
        }
    }
}

/// Label keys the desktop reads from `SandboxInfo.labels`. The protocol has no
/// agent/model/project/branch fields; a creator that wants them shown writes
/// these labels. Absent label → the field is `None` (never guessed).
pub mod label_keys {
    pub const AGENT: &str = "nanosb.agent";
    pub const MODEL: &str = "nanosb.model";
    pub const PROJECT: &str = "nanosb.project";
    /// The id of the app's project it is of; empty: of none.
    pub const PROJECT_ID: &str = "nanosb.project-id";
    /// The several folders it works in, as a JSON array of their paths.
    pub const FOLDERS: &str = "nanosb.folders";
    /// The names of the several Git repositories it has clones of, as a JSON array.
    pub const REPOSITORIES: &str = "nanosb.repositories";
    pub const BRANCH: &str = "nanosb.branch";
    /// The app imported it from a sandbox.yml.
    pub const IMPORTED: &str = "nanosb.imported";
}

/// The state every view shows a sandbox in, decided here in the core: what
/// the runtime reports (starting / running / stopped / error, and paused
/// from `SandboxInfo.paused`, being snapshotted from `.snapshotting`), or what the app is doing to it meanwhile
/// ([`crate::activity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum SandboxRowState {
    Starting,
    Running,
    Stopped,
    Error,
    Paused,
    /// Pause was asked for; not suspended yet.
    Pausing,
    /// Resume was asked for; not running yet.
    Resuming,
    /// A Stop, Kill, Remove or Recreate was asked for; still running.
    Stopping,
    /// A restart was asked for; it does not run again yet.
    Restarting,
    /// Stopped, and being removed.
    Removing,
    /// A snapshot of it is being taken; it runs.
    Snapshotting,
    /// The same, and its VM is on hold while its disks are copied.
    Held,
}

/// One sandbox as the Sandboxes view renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxRow {
    pub name: String,
    pub image: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub state: SandboxRowState,
    /// `Stopping` or `Restarting` for longer than its grace
    /// ([`crate::activity::OVERDUE`]): Kill is offered again.
    pub overdue: bool,
    /// While it stops (or restarts): a save of its work that moves on
    /// (Windows' isolated workspace, `save-progress.json`), the bytes saved so
    /// far. Never `overdue` meanwhile.
    #[ts(type = "number | null")]
    pub saving_bytes: Option<u64>,
    /// What the user loses with this run, in the words of the CLI and the TUI
    /// (`nanosb_host::agent::ends_with_run`): v0.3.0 has the disk of a sandbox
    /// only while it runs. A confirm says it before the app ends the run.
    pub ends_with_run: Option<String>,
    pub exit_code: Option<i32>,
    /// `host->guest/proto` strings. The list protocol does not carry published
    /// ports, so this is empty until it does.
    pub ports: Vec<String>,
    pub project: Option<String>,
    /// The app's project it is of ([`label_keys::PROJECT_ID`]): `""` for none, `None`
    /// when it doesn't say, and `project` tells.
    pub project_id: Option<String>,
    /// The folders it works in when it has several ([`label_keys::FOLDERS`]); `project`
    /// is then a folder of its own.
    pub folders: Vec<String>,
    pub branch: Option<String>,
    /// Unix epoch milliseconds of the last start, if known.
    #[ts(type = "number | null")]
    pub started_at_ms: Option<u64>,
    pub labels: BTreeMap<String, String>,
}

/// The last run of a sandbox that is not running (the Sandboxes drawer's
/// Last run card), from its `state.json` (`sandbox_last_run`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LastRun {
    /// When the run started (Unix ms; `state.json` `started_at`), if known.
    #[ts(type = "number | null")]
    pub started_ms: Option<u64>,
    /// When it stopped (Unix ms): `state.json` `exited_at_ms`, else (a
    /// terminal state written by an older supervisor) the file's
    /// modification time, the moment that state was written. `None` for a
    /// state that still reads starting or running (its supervisor is gone).
    #[ts(type = "number | null")]
    pub stopped_ms: Option<u64>,
    pub exit_code: Option<i32>,
    /// The run failed (a recorded start failure, an `error` state or an
    /// abnormal exit the app did not ask for), as a stopped pane reads it.
    pub failed: bool,
    /// Why: `state.json` `failure`, else the VM's last log lines for an
    /// abnormal exit; `None` for a plain stop.
    pub reason: Option<String>,
}

/// What the Sandboxes drawer's details list shows beyond the row: the
/// limits and the guest workdir from the sandbox's saved `config.json`
/// (`sandbox_details`); never its environment. A field the file lacks is
/// `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxDetails {
    pub cpus: Option<u32>,
    pub memory_mb: Option<u32>,
    /// `Some(0)` is "no timeout".
    pub timeout_secs: Option<u32>,
    /// The guest folder the project is mounted at (its `workdir`).
    pub workdir: Option<String>,
    /// Published ports, `host → guest` (`3000 → 3000`, `/udp` when not tcp).
    pub ports: Vec<String>,
    /// Volumes and folders added to it, `name → guest path`; not its project
    /// and nothing the app mounts for itself.
    pub volumes: Vec<String>,
    /// The host home folder, so the drawer can write the project as `~/…`.
    pub home: Option<String>,
}

/// Incremental change to the sandbox list. Empty patches are never emitted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxesPatch {
    /// The revision the rows are at with it ([`crate::watchers::SandboxList`]).
    #[ts(type = "number")]
    pub revision: u64,
    pub upserted: Vec<SandboxRow>,
    pub removed: Vec<String>,
}

impl SandboxesPatch {
    pub fn is_empty(&self) -> bool {
        self.upserted.is_empty() && self.removed.is_empty()
    }
}

/// Payload of [`METRICS_EVENT`].
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct MetricsEvent {
    pub name: String,
    /// CPU use in percent of all the sandbox's vCPUs, 0 to 100.
    pub cpu_pct: f64,
    /// The sandbox's vCPUs (0: not known).
    pub cpus: u32,
    /// What the programs in the sandbox use (the VM's memory on this computer
    /// when the sandbox does not say).
    #[ts(type = "number")]
    pub mem_bytes: u64,
    /// The memory of this computer that the sandbox takes, with its file cache.
    #[ts(type = "number")]
    pub host_mem_bytes: u64,
    /// The sandbox's memory size (0: not known).
    #[ts(type = "number")]
    pub mem_total_bytes: u64,
    #[ts(type = "number")]
    pub disk_bytes: u64,
}

/// What `sandbox_action` can do to one sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum SandboxAction {
    Stop,
    Kill,
    Pause,
    Resume,
    Restart,
    Remove,
}

/// One sandbox `sandboxes_prune_stopped` could not remove.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PruneFailure {
    pub name: String,
    pub error: ApiError,
}

/// Outcome of `sandboxes_prune_stopped`: every candidate is attempted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PruneReport {
    pub removed: Vec<String>,
    pub failed: Vec<PruneFailure>,
}

/// Host resources from `nanosb_host::capacity` (every field best-effort).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct HostCapacityDto {
    pub cpu_count: u32,
    #[ts(type = "number | null")]
    pub memory_total_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub memory_available_bytes: Option<u64>,
    #[ts(type = "number | null")]
    pub disk_free_bytes: Option<u64>,
}

impl From<nanosb_host::capacity::HostCapacity> for HostCapacityDto {
    fn from(c: nanosb_host::capacity::HostCapacity) -> Self {
        Self {
            cpu_count: u32::try_from(c.cpu_count).unwrap_or(u32::MAX),
            memory_total_bytes: c.memory_total_bytes,
            memory_available_bytes: c.memory_available_bytes,
            disk_free_bytes: c.disk_free_bytes,
        }
    }
}

/// Everything the shell needs to render its first frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AppBootstrap {
    /// The app's version (the workspace version from `VERSION`).
    pub version: String,
    pub runtime: RuntimeStatus,
    pub host: HostCapacityDto,
}

/// Payload of [`RUNTIME_EVENT`]: exactly one of `status` / `error` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RuntimeUpdate {
    pub status: Option<RuntimeStatus>,
    pub error: Option<ApiError>,
}

impl From<&Result<RuntimeStatus, ApiError>> for RuntimeUpdate {
    fn from(r: &Result<RuntimeStatus, ApiError>) -> Self {
        match r {
            Ok(s) => Self {
                status: Some(s.clone()),
                error: None,
            },
            Err(e) => Self {
                status: None,
                error: Some(e.clone()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_capacity_serializes_bytes_as_numbers() {
        let dto = HostCapacityDto {
            cpu_count: 8,
            memory_total_bytes: Some(17_179_869_184),
            memory_available_bytes: None,
            disk_free_bytes: Some(1),
        };
        let v = serde_json::to_value(dto).unwrap();
        assert_eq!(v["cpu_count"], 8);
        assert_eq!(v["memory_total_bytes"], 17_179_869_184u64);
        assert!(v["memory_available_bytes"].is_null());
    }

    #[test]
    fn runtime_update_carries_the_error_code() {
        let r: Result<RuntimeStatus, ApiError> = Err(ApiError::runtime_unavailable("gone"));
        let v = serde_json::to_value(RuntimeUpdate::from(&r)).unwrap();
        assert!(v["status"].is_null());
        assert_eq!(v["error"]["code"], "RuntimeUnavailable");
        assert_eq!(v["error"]["message"], "gone");
    }
}
