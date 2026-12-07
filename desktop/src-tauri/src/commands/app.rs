//! App-level commands: bootstrap and runtime status.

use tauri::{AppHandle, Manager};

use crate::dto::{AppBootstrap, HostCapacityDto};
use crate::error::ApiError;
use crate::runtime_mgr::{RuntimeMonitor, RuntimeStatus};

/// Ensure the helper (reuse, or spawn when none is listening) and emit
/// `app://runtime` if its status changed. Blocking: call off the main thread.
pub fn refresh_runtime(app: &AppHandle) -> Result<RuntimeStatus, ApiError> {
    let monitor = app.state::<RuntimeMonitor>();
    monitor.refresh(|update| crate::emit_runtime(app, update))
}

/// First call the shell makes: app version, helper status, host capacity.
#[tauri::command]
pub async fn app_bootstrap(app: AppHandle) -> Result<AppBootstrap, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = refresh_runtime(&app)?;
        Ok(AppBootstrap {
            version: env!("CARGO_PKG_VERSION").to_string(),
            runtime,
            host: HostCapacityDto::from(nanosb_host::capacity::HostCapacity::detect()),
        })
    })
    .await
    .map_err(|e| ApiError::internal(format!("bootstrap task failed: {e}")))?
}
