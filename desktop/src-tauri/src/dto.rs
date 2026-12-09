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

/// Label keys the desktop reads from `SandboxInfo.labels`. The protocol has no
/// agent/model/project/branch fields; a creator that wants them shown writes
/// these labels. Absent label → the field is `None` (never guessed).
pub mod label_keys {
    pub const AGENT: &str = "nanosb.agent";
    pub const MODEL: &str = "nanosb.model";
    pub const PROJECT: &str = "nanosb.project";
    pub const BRANCH: &str = "nanosb.branch";
}

/// Lifecycle state shown in the table. The protocol reports
/// starting/running/stopped/error; `Paused` is reserved for helpers that
/// report it (none do today).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum SandboxRowState {
    Starting,
    Running,
    Stopped,
    Error,
    Paused,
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
    pub exit_code: Option<i32>,
    /// `host->guest/proto` strings. The list protocol does not carry published
    /// ports, so this is empty until it does.
    pub ports: Vec<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
    /// Unix epoch milliseconds of the last start, if known.
    #[ts(type = "number | null")]
    pub started_at_ms: Option<u64>,
    pub labels: BTreeMap<String, String>,
}

/// Incremental change to the sandbox list. Empty patches are never emitted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxesPatch {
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
    pub cpu_pct: f64,
    #[ts(type = "number")]
    pub mem_bytes: u64,
    /// The sandbox's memory size (0 when the runtime does not say).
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
