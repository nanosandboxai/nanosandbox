//! Nanosandbox Desktop — the Tauri app's Rust core.
//!
//! Talks to the runtime only through the NDJSON protocol (`nanosb-client`);
//! never links libkrun (`scripts/check-no-ffi.sh nanosb-desktop`).

pub mod commands;
pub mod dto;
pub mod error;
pub mod runtime_mgr;

use std::time::Duration;

use tauri::Emitter;

use crate::dto::RUNTIME_EVENT;
use crate::runtime_mgr::{RuntimeCfg, RuntimeMonitor};

/// How often the background monitor re-probes the helper.
const MONITOR_INTERVAL: Duration = Duration::from_secs(5);

/// Build and run the app.
pub fn run() {
    let monitor = RuntimeMonitor::new(RuntimeCfg::from_env(runtime_mgr::bundled_runtime_path()));
    tauri::Builder::default()
        .manage(monitor)
        .setup(|app| {
            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("runtime-monitor".into())
                .spawn(move || loop {
                    std::thread::sleep(MONITOR_INTERVAL);
                    commands::app::refresh_runtime(&handle).ok();
                })?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![commands::app::app_bootstrap])
        .run(tauri::generate_context!())
        .unwrap_or_else(|e| {
            eprintln!("nanosb-desktop: failed to run: {e}");
            std::process::exit(1);
        });
}

/// Broadcast a runtime update to the WebView.
fn emit_runtime(app: &tauri::AppHandle, update: &dto::RuntimeUpdate) {
    if let Err(e) = app.emit(RUNTIME_EVENT, update) {
        eprintln!("nanosb-desktop: failed to emit {RUNTIME_EVENT}: {e}");
    }
}
