//! Environment variables over IPC: Settings → Environment (app-wide) and
//! `.env` import. Names, non-secret values and the `secret` flag
//! travel to the WebView; a secret's value only ever travels the other way
//! and goes straight into the OS keychain. See [`crate::env_vars`].

use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use super::keys::Keys;
use super::sandboxes::blocking;
use crate::env_vars::{self, AppEnv, EnvImportPick, EnvImportPreview, EnvInput, SandboxEnvStore};
use crate::error::ApiError;
use crate::settings_store::SettingsStore;

fn app_env(app: &AppHandle) -> AppEnv {
    let keys = app.state::<Keys>();
    let settings = app.state::<SettingsStore>();
    AppEnv {
        vars: env_vars::app_rows(&settings, keys.secrets()),
        store: keys.store_label().to_string(),
        import_login_shell: settings.get().keys.import_login_shell,
        login_shell: keys.login_status(),
    }
}

/// Broadcast `settings.json` after an app-wide change (even a half-done one).
fn settings_changed(app: &AppHandle) {
    super::prefs::emit_settings(app, &app.state::<SettingsStore>().get());
}

// ── App-wide ──────────────────────────────────────────────────────────────

/// Settings → Environment: the app-wide variables (names, non-secret values,
/// `secret`), the keychain's name and the login-shell import.
#[tauri::command]
pub async fn env_vars_get(app: AppHandle) -> Result<AppEnv, ApiError> {
    blocking(move || Ok(app_env(&app))).await
}

/// Add or replace an app-wide variable. `value: null` keeps the stored
/// value (an edit that only changes Secret). A secret's value goes into the
/// keychain and is never returned.
#[tauri::command]
pub async fn env_var_set(
    app: AppHandle,
    name: String,
    value: Option<String>,
    secret: bool,
) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let input = EnvInput {
            name,
            value,
            secret,
        };
        let result = env_vars::app_set(&app.state::<SettingsStore>(), keys.secrets(), &input);
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}

/// Delete an app-wide variable (and its keychain value).
#[tauri::command]
pub async fn env_var_delete(app: AppHandle, name: String) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let keys = app.state::<Keys>();
        let result = env_vars::app_delete(&app.state::<SettingsStore>(), keys.secrets(), &name);
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}

/// What importing the `.env` file at `path` would save, and the lines it
/// skips. `sandbox`: compare with that sandbox's own variables instead of
/// the app-wide ones. Values of rows that look secret stay in Rust.
#[tauri::command]
pub async fn env_import_preview(
    app: AppHandle,
    path: String,
    sandbox: Option<String>,
) -> Result<EnvImportPreview, ApiError> {
    blocking(move || {
        let path = PathBuf::from(path);
        let parsed = env_vars::read_dotenv(&path)?;
        let existing = match &sandbox {
            Some(name) => app
                .state::<SandboxEnvStore>()
                .load(name)?
                .vars
                .into_iter()
                .map(|v| v.name)
                .collect(),
            None => app
                .state::<SettingsStore>()
                .get()
                .env
                .vars
                .into_iter()
                .map(|v| v.name)
                .collect(),
        };
        Ok(env_vars::preview(&path, &parsed, &existing))
    })
    .await
}

/// Save the chosen rows of the `.env` file at `path` as app-wide variables
/// (the file is read again here, so no value crosses IPC).
#[tauri::command]
pub async fn env_import_apply(
    app: AppHandle,
    path: String,
    picks: Vec<EnvImportPick>,
) -> Result<AppEnv, ApiError> {
    blocking(move || {
        let parsed = env_vars::read_dotenv(&PathBuf::from(path))?;
        let keys = app.state::<Keys>();
        let result = env_vars::app_import(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &parsed,
            &picks,
        );
        settings_changed(&app);
        result?;
        Ok(app_env(&app))
    })
    .await
}
