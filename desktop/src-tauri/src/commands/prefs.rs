//! `settings.json` over IPC: `settings_get` and `settings_set(patch)`.
//! The WebView never writes the file; see [`crate::settings_store`].

use tauri::{AppHandle, Emitter, Manager};

use crate::error::ApiError;
use crate::settings_store::{Settings, SettingsStore, SettingsView};

/// Broadcast after every saved change (payload: [`Settings`]).
pub const SETTINGS_EVENT: &str = "app://settings";

/// The settings and what was wrong with the saved file.
#[tauri::command]
pub fn settings_get(app: AppHandle) -> SettingsView {
    app.state::<SettingsStore>().view()
}

/// Apply a JSON merge patch (`null` resets a value), save, and broadcast.
/// An invalid value is a `Conflict` and changes nothing.
#[tauri::command]
pub async fn settings_set(app: AppHandle, patch: serde_json::Value) -> Result<Settings, ApiError> {
    super::sandboxes::blocking(move || {
        let next = app.state::<SettingsStore>().update(&patch)?;
        if let Err(e) = app.emit(SETTINGS_EVENT, &next) {
            eprintln!("nanosb-desktop: failed to emit {SETTINGS_EVENT}: {e}");
        }
        Ok(next)
    })
    .await
}
