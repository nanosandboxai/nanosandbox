//! The MCP store over IPC ([`crate::mcp_store`]): the page (list, save,
//! delete, default, usage) and each sandbox's servers
//! ([`crate::sandbox_mcp`]: its panel, saved picks, Apply), and each
//! remote server's saved check ([`check`], [`ignore`]).
//!
//! Every command runs off the async runtime ([`blocking`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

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

/// Add or edit a server ([`mcp_store::save`]). An edit that drops its
/// sign-in ([`crate::mcp_broker::drops_sign_in`]: no longer OAuth, or a URL
/// on another origin) deletes the grant and revokes its routes, so a token
/// never reaches another server.
pub fn save_entry(
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    signins: &super::mcp_auth::McpBroker,
    input: McpInput,
) -> Result<McpEntry, ApiError> {
    let old = input
        .id
        .as_ref()
        .and_then(|id| settings.read(|s| s.mcp.entries.iter().find(|e| &e.id == id).cloned()));
    let saved = mcp_store::save(settings, store, input, None)?;
    if old
        .as_ref()
        .is_some_and(|o| crate::mcp_broker::drops_sign_in(o, Some(&saved)))
    {
        signins.drop_entry(store, &saved.id).map_err(|e| {
            ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{} was saved, but its sign-in could not be removed ({e})",
                    saved.name
                ),
            )
        })?;
    }
    Ok(saved)
}

/// Delete `ids` from the store and from every sandbox's picks; a server
/// that signed in loses its grant and routes. A sign-in that can't be
/// removed is reported once the picks are dropped too (the servers are
/// gone from the store either way).
pub fn delete(
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    home: &Path,
    ids: &[String],
    signins: &super::mcp_auth::McpBroker,
) -> Result<McpDeleteResult, ApiError> {
    let gone = mcp_store::delete(settings, store, ids)?;
    let failed: Vec<String> = gone
        .iter()
        .filter(|e| crate::mcp_broker::drops_sign_in(e, None))
        .filter_map(|e| {
            signins
                .drop_entry(store, &e.id)
                .err()
                .map(|err| format!("{} ({err})", e.name))
        })
        .collect();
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
    if !failed.is_empty() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!(
                "deleted, but these sign-ins were not removed: {}",
                failed.join(", ")
            ),
        ));
    }
    Ok(out)
}

// ── Commands ──────────────────────────────────────────────────────────────

/// The store's MCP servers, in the order they were added.
#[tauri::command]
pub async fn mcp_list(app: AppHandle) -> Result<Vec<McpEntry>, ApiError> {
    blocking(move || Ok(mcp_store::list(&app.state::<SettingsStore>()))).await
}

/// Add (`input.id == null`) or edit an MCP server ([`mcp_store::save`]).
/// The settings go out even on an error: a save whose sign-in cleanup
/// failed is saved all the same.
#[tauri::command]
pub async fn mcp_save(app: AppHandle, input: McpInput) -> Result<McpEntry, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let result = save_entry(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &app.state::<super::mcp_auth::McpBroker>(),
            input,
        );
        settings_changed(&app);
        result
    })
    .await
}

/// Delete MCP servers `ids` (and their secret values). The settings go
/// out even on an error: one after the store changed (a secret value or a
/// sign-in not removed) leaves the servers deleted.
#[tauri::command]
pub async fn mcp_delete(app: AppHandle, ids: Vec<String>) -> Result<McpDeleteResult, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let result = delete(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &home(),
            &ids,
            &app.state::<super::mcp_auth::McpBroker>(),
        );
        settings_changed(&app);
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

/// Give a sandbox the app did not create an MCP record
/// ([`crate::sandbox_mcp::adopt`]) before its first change; refused when
/// its agent can't be told or has no MCP servers.
fn refuse_unmanaged(app: &AppHandle, home: &Path, sandbox: &str) -> Result<(), ApiError> {
    if managed(app, home, sandbox)? {
        return Ok(());
    }
    let dir = nanosb_host::supervisor::sandboxes_root().join(sandbox);
    let yml =
        super::workspace::sandbox_yml_mcp(&app.state::<super::workspace::Workspace>(), sandbox);
    let record = agent_of(app, sandbox, &dir).and_then(|a| {
        crate::sandbox_mcp::adopt(&mcp_store::list(&app.state::<SettingsStore>()), a, &yml)
    });
    match record {
        Some(r) => crate::sandbox_mcp::save(home, sandbox, &r),
        None => Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("The app can't tell which agent {sandbox} runs, so it can't change its MCP servers."),
        )),
    }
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
        crate::sandbox_mcp::save_picks(&home, &sandbox, &picks, None)?;
        super::agents::remember_setup(&app, &sandbox, crate::project_setup::Part::Mcp, &picks);
        Ok(())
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
        let result = crate::sandbox_mcp::apply(
            &home,
            &dir,
            &sandbox,
            &mcp_store::list(&app.state::<SettingsStore>()),
            &picks,
            keys.secrets(),
            app.state::<super::mcp_auth::McpBroker>().get(),
            agent_of(&app, &sandbox, &dir),
            running,
            now_ms(),
        )?;
        super::agents::remember_setup(&app, &sandbox, crate::project_setup::Part::Mcp, &picks);
        Ok(result)
    })
    .await
}

/// Keep `sandbox`'s routes through the MCP sign-in proxy to what its saved
/// record names ([`crate::sandbox_mcp::prune_to_saved`]): after a create or
/// recreate that was refused or failed.
pub(crate) fn prune_to_saved(app: &AppHandle, sandbox: &str) {
    crate::sandbox_mcp::prune_to_saved(
        &home(),
        app.state::<super::mcp_auth::McpBroker>().get(),
        sandbox,
        &mcp_store::list(&app.state::<SettingsStore>()),
    );
}

/// Keep `sandbox`'s routes through the MCP sign-in proxy to what `record`
/// names ([`crate::sandbox_mcp::routed`]): after a create or recreate.
pub(crate) fn prune_to(app: &AppHandle, sandbox: &str, record: &crate::sandbox_mcp::SandboxMcp) {
    let keep = crate::sandbox_mcp::routed(&mcp_store::list(&app.state::<SettingsStore>()), record);
    crate::sandbox_mcp::prune_routes(
        app.state::<super::mcp_auth::McpBroker>().get(),
        sandbox,
        &keep,
    );
}

/// Write `sandbox`'s saved MCP picks into its agent config again (after the
/// sign-in proxy moved to another port, [`crate::mcp_broker::StartNote`]):
/// the same path as Apply, so a running sandbox shows "Restart to load
/// changes". A sandbox with no MCP record or no state folder is skipped.
pub(super) fn reapply(app: &AppHandle, home: &Path, sandbox: &str) -> Result<(), ApiError> {
    let Some(record) = crate::sandbox_mcp::load(home, sandbox)? else {
        return Ok(());
    };
    let dir = nanosb_host::supervisor::sandboxes_root().join(sandbox);
    if !dir.join("state").is_dir() {
        return Ok(());
    }
    let running = nanosb_host::supervisor::client::SupervisorClient::at(dir.clone()).is_running();
    let keys = keys(app);
    crate::sandbox_mcp::apply(
        home,
        &dir,
        sandbox,
        &mcp_store::list(&app.state::<SettingsStore>()),
        &record.picks,
        keys.secrets(),
        app.state::<super::mcp_auth::McpBroker>().get(),
        agent_of(app, sandbox, &dir),
        running,
        now_ms(),
    )?;
    Ok(())
}

// ── Catalogs, add, import, test ───────────────────────────────────────────

/// One server to add: its settings (from a catalog option, an import or
/// the dialog) and where it came from.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpAddItem {
    pub input: McpInput,
    pub source: crate::mcp_store::McpSource,
}

/// One item's outcome: `ok` the server, else `error` why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpAddResult {
    /// The server's name as sent.
    pub key: String,
    pub ok: Option<McpEntry>,
    pub error: Option<String>,
}

/// A custom catalog as the Add catalog form sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpCatalogInput {
    pub id: Option<String>,
    pub name: String,
    pub url: String,
}

fn rows(settings: &SettingsStore) -> Vec<crate::mcp_catalog::SourceRow> {
    crate::mcp_catalog::source_rows(&mcp_store::catalog_settings(settings))
}

/// Add each item to the store independently: one failing does not stop
/// the others.
pub fn add(
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    items: Vec<McpAddItem>,
) -> Vec<McpAddResult> {
    items
        .into_iter()
        .map(|item| {
            let key = item.input.name.clone();
            let mut input = item.input;
            input.id = None;
            match mcp_store::save(settings, store, input, Some(item.source)) {
                Ok(e) => McpAddResult {
                    key,
                    ok: Some(e),
                    error: None,
                },
                Err(e) => McpAddResult {
                    key: key.clone(),
                    ok: None,
                    error: Some(format!("{key}: {}", e.message)),
                },
            }
        })
        .collect()
}

/// Add or edit a custom catalog after fetching its list once; a URL that
/// is the removed built-in's lists the built-in again.
pub fn catalog_save(
    settings: &SettingsStore,
    home: &Path,
    input: McpCatalogInput,
    now: u64,
) -> Result<crate::mcp_catalog::McpCatalogEntry, ApiError> {
    let url = input.url.trim().to_string();
    let name = input.name.trim().to_string();
    if input.id.is_none() {
        for (bid, _, _) in mcp_store::BUILTIN_CATALOGS {
            let removed = mcp_store::catalog_removed(&mcp_store::catalog_settings(settings), bid);
            let same = mcp_store::builtin_url(bid)
                .is_some_and(|u| u.trim_end_matches('/') == url.trim_end_matches('/'));
            if removed && same {
                mcp_store::restore_builtin(settings, bid)?;
                return entry_of(settings, home, bid);
            }
        }
    }
    mcp_store::check_catalog(settings, input.id.as_deref(), &name, &url)?;
    let probe = crate::mcp_catalog::SourceRow {
        id: input.id.clone().unwrap_or_else(|| "new".into()),
        name: name.clone(),
        url: url.clone(),
        enabled: true,
        builtin: false,
    };
    crate::mcp_catalog::fetch_page(&url, &probe.id, &name, None, 1)
        .map_err(|e| ApiError::new(ApiErrorCode::Conflict, format!("URL: {e}")))?;
    let saved = mcp_store::put_catalog(settings, input.id.as_deref(), &name, &url)?;
    let row = crate::mcp_catalog::SourceRow {
        id: saved.id.clone(),
        ..probe
    };
    // Best effort: its list is fetched again on the next catalog call.
    let _ = crate::mcp_catalog::check_source(home, &row, now);
    entry_of(settings, home, &saved.id)
}

fn entry_of(
    settings: &SettingsStore,
    home: &Path,
    id: &str,
) -> Result<crate::mcp_catalog::McpCatalogEntry, ApiError> {
    crate::mcp_catalog::catalog_entries(home, &rows(settings))
        .into_iter()
        .find(|c| c.id == id)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("catalog {id} no longer exists"),
            )
        })
}

/// The catalogs' servers (`query`: a name search; `refresh`: fetch the
/// cached pages again).
#[tauri::command]
pub async fn mcp_catalog(
    app: AppHandle,
    query: String,
    refresh: bool,
) -> Result<crate::mcp_catalog::McpCatalogList, ApiError> {
    blocking(move || {
        let settings = app.state::<SettingsStore>();
        Ok(crate::mcp_catalog::catalog(
            &home(),
            &rows(&settings),
            &mcp_store::list(&settings),
            &query,
            refresh,
            now_ms(),
        ))
    })
    .await
}

/// The catalogs: the built-in registry, then the user's.
#[tauri::command]
pub async fn mcp_catalogs(
    app: AppHandle,
) -> Result<Vec<crate::mcp_catalog::McpCatalogEntry>, ApiError> {
    blocking(move || {
        Ok(crate::mcp_catalog::catalog_entries(
            &home(),
            &rows(&app.state::<SettingsStore>()),
        ))
    })
    .await
}

/// Add or edit a custom catalog ([`catalog_save`]).
#[tauri::command]
pub async fn mcp_catalog_save(
    app: AppHandle,
    input: McpCatalogInput,
) -> Result<crate::mcp_catalog::McpCatalogEntry, ApiError> {
    blocking(move || {
        let result = catalog_save(&app.state::<SettingsStore>(), &home(), input, now_ms());
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Switch catalog `id` on or off.
#[tauri::command]
pub async fn mcp_catalog_set_enabled(
    app: AppHandle,
    id: String,
    on: bool,
) -> Result<crate::mcp_catalog::McpCatalogEntry, ApiError> {
    blocking(move || {
        let settings = app.state::<SettingsStore>();
        mcp_store::set_catalog_enabled(&settings, &id, on)?;
        settings_changed(&app);
        entry_of(&settings, &home(), &id)
    })
    .await
}

/// Remove catalog `id` (its servers stay).
#[tauri::command]
pub async fn mcp_catalog_delete(app: AppHandle, id: String) -> Result<(), ApiError> {
    blocking(move || {
        mcp_store::delete_catalog(&app.state::<SettingsStore>(), &id)?;
        crate::mcp_catalog::forget_source(&home(), &id);
        settings_changed(&app);
        Ok(())
    })
    .await
}

/// Add each item to the store ([`add`]).
#[tauri::command]
pub async fn mcp_add(
    app: AppHandle,
    items: Vec<McpAddItem>,
) -> Result<Vec<McpAddResult>, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let out = add(&app.state::<SettingsStore>(), keys.secrets(), items);
        if out.iter().any(|r| r.ok.is_some()) {
            settings_changed(&app);
        }
        Ok(out)
    })
    .await
}

/// The MCP servers in another tool's config file.
#[tauri::command]
pub async fn mcp_import_scan(
    app: AppHandle,
    path: String,
) -> Result<Vec<crate::mcp_catalog::McpImportCandidate>, ApiError> {
    blocking(move || {
        crate::mcp_catalog::import_scan(
            Path::new(&path),
            &mcp_store::list(&app.state::<SettingsStore>()),
        )
    })
    .await
}

/// Other tools' MCP configs that exist on this computer (`project`: a
/// project folder whose `.mcp.json` is offered too).
#[tauri::command]
pub async fn mcp_import_locations(
    project: Option<String>,
) -> Result<Vec<crate::mcp_catalog::McpImportLocation>, ApiError> {
    blocking(move || {
        let home_dir = crate::fsio::home_var()
            .map(PathBuf::from)
            .unwrap_or_default();
        Ok(crate::mcp_catalog::import_locations(
            &home_dir,
            crate::fsio::app_data_dir().as_deref(),
            project.as_deref().map(Path::new),
        ))
    })
    .await
}

/// Test a remote server's settings as the dialog has them
/// ([`crate::mcp_catalog::test_remote`]); never stored.
#[tauri::command]
pub async fn mcp_test(
    app: AppHandle,
    input: McpInput,
) -> Result<crate::mcp_catalog::McpTestResult, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let stored = input.id.as_ref().and_then(|id| {
            mcp_store::list(&app.state::<SettingsStore>())
                .into_iter()
                .find(|e| &e.id == id)
        });
        Ok(
            match crate::mcp_catalog::test_target(&input, stored.as_ref(), keys.secrets()) {
                Ok((url, sse, headers)) => crate::mcp_catalog::test_remote(&url, sse, &headers),
                Err(e) => crate::mcp_catalog::McpTestResult {
                    error: Some(e),
                    ..Default::default()
                },
            },
        )
    })
    .await
}

// ── Check ─────────────────────────────────────────────────────────────────

/// One server's check in flight: its result once done, and how many
/// callers wait for it.
#[derive(Default)]
struct Slot {
    state: Mutex<(Option<Result<McpEntry, ApiError>>, usize)>,
    done: Condvar,
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The checks in flight (app state): one per server at a time; a second
/// caller waits for the first and gets its result.
#[derive(Default)]
pub struct McpChecks {
    inflight: Mutex<HashMap<String, Arc<Slot>>>,
}

/// Ends the leader's run even when it panics: the result (or an error) goes
/// to every waiter and the slot is freed.
struct Finish<'a> {
    checks: &'a McpChecks,
    id: &'a str,
    slot: Arc<Slot>,
    result: Option<Result<McpEntry, ApiError>>,
}

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        let result = self
            .result
            .take()
            .unwrap_or_else(|| Err(ApiError::internal("the check stopped")));
        locked(&self.checks.inflight).remove(self.id);
        locked(&self.slot.state).0 = Some(result);
        self.slot.done.notify_all();
    }
}

impl McpChecks {
    /// Run `f` for server `id` unless a run is in flight; then wait for
    /// that one and return its result.
    fn run(
        &self,
        id: &str,
        f: impl FnOnce() -> Result<McpEntry, ApiError>,
    ) -> Result<McpEntry, ApiError> {
        let (slot, leader) = {
            let mut map = locked(&self.inflight);
            match map.get(id) {
                Some(s) => (s.clone(), false),
                None => {
                    let s = Arc::new(Slot::default());
                    map.insert(id.to_string(), s.clone());
                    (s, true)
                }
            }
        };
        if leader {
            let mut finish = Finish {
                checks: self,
                id,
                slot: slot.clone(),
                result: None,
            };
            let r = f();
            finish.result = Some(r.clone());
            return r;
        }
        let mut st = locked(&slot.state);
        st.1 += 1;
        while st.0.is_none() {
            st = slot
                .done
                .wait(st)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        st.1 -= 1;
        st.0.clone()
            .unwrap_or_else(|| Err(ApiError::internal("the check stopped")))
    }

    /// How many callers wait for server `id`'s check in flight.
    #[cfg(test)]
    pub(crate) fn waiting(&self, id: &str) -> usize {
        locked(&self.inflight)
            .get(id)
            .map_or(0, |s| locked(&s.state).1)
    }
}

/// Check remote server `id` (the probe Test connection sends, within
/// `timeout`, its secret headers read from `store`), save what it found
/// ([`mcp_store::record_check`]: an OAuth server with no sign-in and no
/// secret header is switched to OAuth) and return it as saved. A local
/// server is refused. One check per server at a time ([`McpChecks`]).
pub fn check(
    settings: &SettingsStore,
    store: &dyn crate::keys::SecretStore,
    checks: &McpChecks,
    id: &str,
    timeout: Duration,
) -> Result<McpEntry, ApiError> {
    checks.run(id, || {
        let entry = mcp_store::list(settings)
            .into_iter()
            .find(|e| e.id == id)
            .ok_or_else(|| {
                ApiError::new(
                    ApiErrorCode::NotFound,
                    format!("MCP server {id} no longer exists"),
                )
            })?;
        let (url, sse, headers) = crate::mcp_catalog::check_target(&entry, store)
            .map_err(|e| ApiError::new(ApiErrorCode::Conflict, e))?;
        let found = crate::mcp_catalog::probe(&url, sse, &headers, timeout, true);
        let (result, detail) = crate::mcp_catalog::classify(&found);
        mcp_store::record_check(
            settings,
            id,
            &entry,
            mcp_store::McpCheck {
                result,
                checked_ms: now_ms(),
                detail,
            },
        )
    })
}

/// Ignore (or stop ignoring) what server `id`'s check asks for
/// ([`mcp_store::set_ignored`]).
pub fn ignore(settings: &SettingsStore, id: &str, ignored: bool) -> Result<McpEntry, ApiError> {
    mcp_store::set_ignored(settings, id, ignored)
}

/// Check remote server `id` ([`check`], within
/// [`crate::mcp_catalog::TEST_TIMEOUT`]) and return it as saved.
#[tauri::command]
pub async fn mcp_check(app: AppHandle, id: String) -> Result<McpEntry, ApiError> {
    blocking(move || {
        let keys = keys(&app);
        let result = check(
            &app.state::<SettingsStore>(),
            keys.secrets(),
            &app.state::<McpChecks>(),
            &id,
            crate::mcp_catalog::TEST_TIMEOUT,
        );
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

/// Ignore (or stop ignoring) what server `id`'s check asks for.
#[tauri::command]
pub async fn mcp_ignore(app: AppHandle, id: String, ignored: bool) -> Result<McpEntry, ApiError> {
    blocking(move || {
        let result = ignore(&app.state::<SettingsStore>(), &id, ignored);
        if result.is_ok() {
            settings_changed(&app);
        }
        result
    })
    .await
}

#[cfg(test)]
#[path = "mcp_tests.rs"]
mod tests;
