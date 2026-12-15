//! The MCP store over IPC ([`crate::mcp_store`]): the page (list, save,
//! delete, default, usage) and each sandbox's servers
//! ([`crate::sandbox_mcp`]: its panel, saved picks, Apply).
//!
//! Every command runs off the async runtime ([`blocking`]).

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::blocking;
use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::mcp_store::{self, McpEntry, McpInput};
use crate::settings_store::SettingsStore;

/// What deleting MCP servers changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpDeleteResult {
    /// The sandboxes whose picks or excludes dropped them (their configs
    /// keep the servers until their MCP servers are applied).
    pub sandboxes_updated: Vec<String>,
    /// The sandboxes whose MCP file can't be read or saved.
    pub sandboxes_unreadable: Vec<String>,
}

fn home() -> PathBuf {
    nanosb_host::supervisor::nanosb_home()
}

pub(super) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn settings_changed(app: &AppHandle) {
    super::prefs::emit_settings(app);
}

fn keys(app: &AppHandle) -> super::keys::Keys {
    app.state::<super::keys::Keys>().inner().clone()
}

/// Delete `ids` from the store and from every sandbox's picks.
pub fn delete(
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    home: &Path,
    ids: &[String],
) -> Result<McpDeleteResult, ApiError> {
    mcp_store::delete(settings, store, ids)?;
    let mut out = McpDeleteResult::default();
    for id in ids {
        let d = crate::sandbox_mcp::drop_server(home, id);
        out.sandboxes_updated.extend(d.updated);
        out.sandboxes_unreadable.extend(d.unreadable);
    }
    out.sandboxes_updated.sort();
    out.sandboxes_updated.dedup();
    out.sandboxes_unreadable.sort();
    out.sandboxes_unreadable.dedup();
    Ok(out)
}

// ── Commands ──────────────────────────────────────────────────────────────

/// The store's MCP servers, in the order they were added.
#[tauri::command]
pub async fn mcp_list(app: AppHandle) -> Result<Vec<McpEntry>, ApiError> {
    blocking(move || Ok(mcp_store::list(&app.state::<SettingsStore>()))).await
}

/// Add (`input.id == null`) or edit an MCP server ([`mcp_store::save`]).
#[tauri::command]
pub async fn mcp_save(app: AppHandle, input: McpInput) -> Result<McpEntry, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let result = mcp_store::save(&app.state::<SettingsStore>(), keys.secrets(), input, None);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Delete MCP servers `ids` (and their secret values).
#[tauri::command]
pub async fn mcp_delete(app: AppHandle, ids: Vec<String>) -> Result<McpDeleteResult, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let result = delete(&app.state::<SettingsStore>(), keys.secrets(), &home(), &ids);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// The sandboxes using MCP server `id`, for the delete confirm.
#[tauri::command]
pub async fn mcp_usage(app: AppHandle, id: String) -> Result<Vec<String>, ApiError> {
    blocking(move || {
        let entries = mcp_store::list(&app.state::<SettingsStore>());
        if !entries.iter().any(|e| e.id == id) {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("MCP server {id} no longer exists"),
            ));
        }
        Ok(crate::sandbox_mcp::usage(&home(), &entries, &id))
    })
    .await
}

/// Turn MCP server `id`'s default on or off.
#[tauri::command]
pub async fn mcp_set_default(app: AppHandle, id: String, on: bool) -> Result<McpEntry, ApiError> {
    blocking(move || {
        let result = mcp_store::set_default(&app.state::<SettingsStore>(), &id, on);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

// ── Per sandbox ───────────────────────────────────────────────────────────

/// Whether the app manages `sandbox`'s MCP servers: created or imported in
/// the app (the skills rule), or it has a sandbox-mcp file.
fn managed(app: &AppHandle, home: &Path, sandbox: &str) -> Result<bool, ApiError> {
    Ok(super::skills::managed(app, home, sandbox)?
        || crate::sandbox_mcp::path(home, sandbox)?.is_file())
}

/// The agent `sandbox` runs when its record names none: its saved request,
/// else its `nanosb.agent` label.
fn agent_of(app: &AppHandle, sandbox: &str, dir: &Path) -> Option<sandbox::AgentType> {
    let req = super::skills::saved_request(app, sandbox);
    super::skills::target_of(app, sandbox, dir, req.as_ref()).map(|t| t.agent_type)
}

fn refuse_unmanaged(app: &AppHandle, home: &Path, sandbox: &str) -> Result<(), ApiError> {
    if !managed(app, home, sandbox)? {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!(
                "{sandbox}'s MCP servers are set by its sandbox.yml; the app can't change them."
            ),
        ));
    }
    Ok(())
}

/// `sandbox`'s MCP servers for its side panel ([`crate::sandbox_mcp::view`]).
#[tauri::command]
pub async fn sandbox_mcp_get(
    app: AppHandle,
    sandbox: String,
) -> Result<crate::sandbox_mcp::SandboxMcpView, ApiError> {
    blocking(move || {
        let home = home();
        let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
        let yml = super::workspace::sandbox_yml_mcp(
            &app.state::<super::workspace::Workspace>(),
            &sandbox,
        );
        crate::sandbox_mcp::view(
            &home,
            &dir,
            &sandbox,
            &mcp_store::list(&app.state::<SettingsStore>()),
            managed(&app, &home, &sandbox)?,
            agent_of(&app, &sandbox, &dir),
            yml,
            super::skills::saved_request(&app, &sandbox).is_some(),
        )
    })
    .await
}

/// Save `picks` as `sandbox`'s MCP servers without changing its config
/// (before a Recreate).
#[tauri::command]
pub async fn sandbox_mcp_save_picks(
    app: AppHandle,
    sandbox: String,
    picks: EntryPicks,
) -> Result<(), ApiError> {
    blocking(move || {
        let home = home();
        refuse_unmanaged(&app, &home, &sandbox)?;
        crate::sandbox_mcp::save_picks(&home, &sandbox, &picks, None)
    })
    .await
}

/// Write `picks` into `sandbox`'s agent config now
/// ([`crate::sandbox_mcp::apply`]), running or stopped. `running` in the
/// result: the agent loads them after a restart (the caller asks first).
#[tauri::command]
pub async fn sandbox_mcp_apply(
    app: AppHandle,
    sandbox: String,
    picks: EntryPicks,
) -> Result<crate::sandbox_mcp::McpApplyResult, ApiError> {
    blocking(move || {
        let home = home();
        refuse_unmanaged(&app, &home, &sandbox)?;
        if app
            .state::<super::workspace::Workspace>()
            .creating_in_app(&sandbox)
        {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{sandbox} is still being created. Apply its MCP servers once it is."),
            ));
        }
        let dir = nanosb_host::supervisor::sandboxes_root().join(&sandbox);
        if !dir.join("state").is_dir() {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{sandbox} has no state folder; recreate it to give it MCP servers."),
            ));
        }
        let running =
            nanosb_host::supervisor::client::SupervisorClient::at(dir.clone()).is_running();
        let keys = keys(&app);
        crate::sandbox_mcp::apply(
            &home,
            &dir,
            &sandbox,
            &mcp_store::list(&app.state::<SettingsStore>()),
            &picks,
            keys.secrets(),
            agent_of(&app, &sandbox, &dir),
            running,
            now_ms(),
        )
    })
    .await
}
