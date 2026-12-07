//! IPC data-transfer types. Every type here derives `TS` and is exported to
//! `desktop/src/ipc/bindings/` (by `cargo test -p nanosb-desktop`) so the
//! WebView's types cannot drift from the Rust side.

use serde::Serialize;
use ts_rs::TS;

use crate::error::ApiError;
use crate::runtime_mgr::RuntimeStatus;

/// Event name carrying a [`RuntimeUpdate`] whenever the helper status changes.
pub const RUNTIME_EVENT: &str = "app://runtime";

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
