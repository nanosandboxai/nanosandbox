//! Settings → Provider keys over IPC. Key NAMES and sources only travel to
//! the WebView; a value only ever travels the other way (`provider_key_set`)
//! and goes straight into the OS keychain. See [`crate::keys`].

use std::sync::Arc;

use tauri::{AppHandle, Manager};

use crate::error::{ApiError, ApiErrorCode};
use crate::keys::{self, KeyResolver, LoginShell, ProviderKeys, LOGIN_SHELL_TIMEOUT};
use crate::settings_store::SettingsStore;

/// The resolver as managed state (shared with the login-shell import thread).
pub type Keys = Arc<KeyResolver>;

fn conflict(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn overview(app: &AppHandle) -> ProviderKeys {
    let import = app.state::<SettingsStore>().get().keys.import_login_shell;
    keys::overview(&app.state::<Keys>(), import)
}

/// Run the login shell once (in the background) and keep the known provider
/// keys it exports; a failure is raised as a notice. Called at launch when
/// the setting is on, and when it is turned on.
pub fn spawn_login_shell_import(app: &AppHandle) {
    let handle = app.clone();
    let spawned = std::thread::Builder::new()
        .name("login-shell-import".into())
        .spawn(move || {
            let names = handle.state::<Keys>().names();
            let result =
                keys::import_login_shell(&LoginShell::from_env(), LOGIN_SHELL_TIMEOUT, &names);
            if let Err(e) = &result {
                super::app::notify(
                    &handle,
                    format!("Could not import provider keys from the login shell: {e}"),
                );
            }
            handle.state::<Keys>().set_login_shell(result, true);
        });
    if let Err(e) = spawned {
        super::app::notify(app, format!("Could not start the login-shell import: {e}"));
    }
}

/// Forget the imported login-shell environment (the setting was turned off).
pub fn clear_login_shell(app: &AppHandle) {
    app.state::<Keys>()
        .set_login_shell(Ok(Default::default()), false);
}

/// The listed provider keys (common, set, added): who uses them and where
/// they come from; plus the catalog's names for Add key.
#[tauri::command]
pub async fn provider_keys(app: AppHandle) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || Ok(overview(&app))).await
}

/// Save `value` for `key` in the OS keychain. The value is never logged,
/// returned or written anywhere else.
#[tauri::command]
pub async fn provider_key_set(
    app: AppHandle,
    key: String,
    value: String,
) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || {
        app.state::<Keys>().set(&key, &value).map_err(conflict)?;
        Ok(overview(&app))
    })
    .await
}

/// Copy the value the app resolves from its environment or the login shell
/// into the keychain (the value stays in Rust).
#[tauri::command]
pub async fn provider_key_save(app: AppHandle, key: String) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || {
        app.state::<Keys>()
            .save_to_keychain(&key)
            .map_err(conflict)?;
        Ok(overview(&app))
    })
    .await
}

/// Remove `key` from the keychain (`NotFound` when it was not there).
#[tauri::command]
pub async fn provider_key_remove(app: AppHandle, key: String) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || {
        if !app.state::<Keys>().remove(&key).map_err(conflict)? {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{key} is not in the keychain"),
            ));
        }
        Ok(overview(&app))
    })
    .await
}

/// Add a provider key (Settings → Add key): its name and agents go to
/// `settings.json`, the optional `value` straight into the OS keychain (never
/// logged, returned or written anywhere else). See [`keys::add_key`].
#[tauri::command]
pub async fn key_add(
    app: AppHandle,
    name: String,
    agents: Vec<String>,
    value: Option<String>,
) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || {
        let result = keys::add_key(
            &app.state::<Keys>(),
            &app.state::<SettingsStore>(),
            &name,
            &agents,
            value.as_deref(),
        );
        // A half-done add (row saved, value not) still changed settings.json.
        super::prefs::emit_settings(&app, &app.state::<SettingsStore>().get());
        result?;
        Ok(overview(&app))
    })
    .await
}

/// Delete a provider key: its keychain value and, for an added key, its row.
/// See [`keys::delete_key`].
#[tauri::command]
pub async fn key_delete(app: AppHandle, name: String) -> Result<ProviderKeys, ApiError> {
    super::sandboxes::blocking(move || {
        let result = keys::delete_key(&app.state::<Keys>(), &app.state::<SettingsStore>(), &name);
        super::prefs::emit_settings(&app, &app.state::<SettingsStore>().get());
        result?;
        Ok(overview(&app))
    })
    .await
}
