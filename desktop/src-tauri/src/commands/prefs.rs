//! `settings.json` over IPC: `settings_get` and `settings_set(patch)`.
//! The WebView never writes the file; see [`crate::settings_store`].

use tauri::{AppHandle, Emitter, Manager};

use crate::error::ApiError;
use crate::settings_store::{SavedSettings, SettingsStore, SettingsView};

/// Broadcast after every saved change (payload: [`SavedSettings`]).
pub const SETTINGS_EVENT: &str = "app://settings";

/// Broadcast the store's current settings and revision as
/// [`SETTINGS_EVENT`] (a failure is logged).
pub fn emit_settings(app: &AppHandle) {
    let saved = app.state::<SettingsStore>().saved();
    if let Err(e) = app.emit(SETTINGS_EVENT, &saved) {
        eprintln!("nanosb-desktop: failed to emit {SETTINGS_EVENT}: {e}");
    }
}

/// The settings and what was wrong with the saved file.
#[tauri::command]
pub fn settings_get(app: AppHandle) -> SettingsView {
    app.state::<SettingsStore>().view()
}

/// Apply a JSON merge patch (`null` resets a value), save, and broadcast;
/// returns the saved settings with their revision.
/// Turning the login-shell import on runs it now; turning it off forgets
/// what it imported.
/// An invalid value is a `Conflict` and changes nothing.
#[tauri::command]
pub async fn settings_set(
    app: AppHandle,
    patch: serde_json::Value,
) -> Result<SavedSettings, ApiError> {
    super::sandboxes::blocking(move || {
        // The UI's field rules (vCPUs / memory against this host, …), again.
        crate::validation::check_settings_patch(&patch, &crate::validation::HostLimits::detect())?;
        let store = app.state::<SettingsStore>();
        let was_importing = store.get().keys.import_login_shell;
        let next = store.update_with(|cur| crate::settings_store::generic_patch(cur, &patch))?;
        match (was_importing, next.keys.import_login_shell) {
            (false, true) => super::keys::spawn_login_shell_import(&app),
            (true, false) => super::keys::clear_login_shell(&app),
            _ => {}
        }
        emit_settings(&app);
        // The latest state (a save made since this one carries a higher revision).
        Ok(store.saved())
    })
    .await
}
