//! App-level commands: bootstrap and runtime status.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, State};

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
    crate::timing::bootstrap();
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

/// Event name carrying one notice (a line of text) for the Workspace to show.
pub const NOTICE_EVENT: &str = "app://notice";

/// Notices raised before the WebView could listen (e.g. the orphan-clone
/// cleanup at launch); `startup_notices` hands them over once.
#[derive(Default)]
pub struct Notices(Mutex<Vec<String>>);

/// Tell the user something that happened in the background: kept for a
/// WebView that has not loaded yet, and broadcast to one that has.
pub fn notify(app: &AppHandle, text: String) {
    app.state::<Notices>()
        .0
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(text.clone());
    if let Err(e) = app.emit(NOTICE_EVENT, &text) {
        eprintln!("nanosb-desktop: failed to emit {NOTICE_EVENT}: {e}");
    }
}

/// Notices raised so far (cleared once read). The WebView listens first and
/// then calls this, so it de-duplicates by text.
#[tauri::command]
pub fn startup_notices(notices: State<'_, Notices>) -> Vec<String> {
    std::mem::take(&mut *notices.0.lock().unwrap_or_else(|p| p.into_inner()))
}
