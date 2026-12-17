//! MCP sign-in over IPC ([`crate::mcp_broker`]): start the broker at
//! launch, and Sign in / Sign out / status of the store's OAuth servers.
//! Event [`AUTH_EVENT`] carries an [`McpAuthStatus`] on every change;
//! [`BROKER_EVENT`] the start's [`BrokerNotes`] when there is something to
//! tell (also `mcp_broker_notes`). No token ever crosses IPC.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use nanosb_mcp_broker::{discover, http_client, sign_in, ClientCreds, Grant};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_opener::OpenerExt;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::Notify;
use url::Url;

use super::sandboxes::blocking;
use super::secret_store::Vault;
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::mcp_broker::{
    auth_status, grant_account, reapply_after_start, reapply_moved, Broker, BrokerNotes,
    EntryLookup, McpAuthStatus, AUTH_EVENT, BROKER_EVENT,
};
use crate::mcp_store::{self, McpAuth, McpEntry, McpTransportSetting};
use crate::settings_store::SettingsStore;

/// How long a sign-in waits for the browser.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// What an OAuth server's row says while the proxy is not running.
pub const NOT_RUNNING: &str = "The app's MCP sign-in proxy isn't running";

/// Why a sign-in is refused while the proxy is still starting (at launch).
pub const STARTING: &str = "The app's MCP sign-in proxy is starting. Try again in a moment.";

/// Routes to drop once the proxy has started (they were asked for before).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Revoke {
    Sandbox(String),
    Entry(String),
}

/// The broker (managed state): set once it started; `failed` says why it
/// did not.
#[derive(Default)]
pub struct McpBroker {
    broker: OnceLock<Broker>,
    failed: Mutex<Option<String>>,
    /// Sign-ins under way, each with its run (cancel it with
    /// [`Self::cancel_sign_in`]). The source of truth for "signing in".
    signing_in: Mutex<HashMap<String, SignInRun>>,
    /// The next run's number.
    runs: Mutex<u64>,
    /// Sign-outs (and forgets) per entry: a sign-in that started before one
    /// is not kept ([`Self::save_sign_in`]).
    sign_outs: Mutex<HashMap<String, u64>>,
    /// What the start had to tell, kept for a WebView that was not
    /// listening yet when [`BROKER_EVENT`] went out.
    notes: Mutex<BrokerNotes>,
    /// Revokes asked for before the proxy started (a sandbox removed at
    /// launch): applied by [`Self::install`] before anything can use the
    /// routes. Held across the check for a running proxy, so none is lost.
    pending: Mutex<Vec<Revoke>>,
}

/// One sign-in under way: its number (so an older run's end never takes
/// out a newer one) and its cancel signal.
#[derive(Clone, Debug)]
pub struct SignInRun {
    run: u64,
    cancel: Arc<Notify>,
}

impl SignInRun {
    /// `f`, or `None` once this run is cancelled: `f` is dropped then, so a
    /// sign-in's loopback listener closes and its port is freed.
    pub async fn or_cancelled<F: Future>(&self, f: F) -> Option<F::Output> {
        tokio::select! {
            biased;
            _ = self.cancel.notified() => None,
            out = f => Some(out),
        }
    }
}

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl McpBroker {
    /// A slot holding `broker` (tests; the app sets it in [`start`]).
    pub fn started(broker: Broker) -> Self {
        let slot = Self::default();
        let _ = slot.broker.set(broker);
        slot
    }

    pub fn get(&self) -> Option<&Broker> {
        self.broker.get()
    }

    /// Put the started `broker` in place: the revokes asked for while it
    /// started are applied to its routes first. `false` (nothing changed)
    /// when one is in place already.
    pub fn install(&self, broker: Broker) -> bool {
        let mut pending = locked(&self.pending);
        if self.broker.get().is_some() {
            return false;
        }
        for r in pending.drain(..) {
            let done = match &r {
                Revoke::Sandbox(s) => broker.routes.revoke_sandbox(s),
                Revoke::Entry(id) => broker.routes.revoke_entry(id),
            };
            if let Err(e) = done {
                eprintln!(
                    "nanosb-desktop: {r:?}: MCP routes not revoked: {}",
                    e.message
                );
            }
        }
        self.broker.set(broker).is_ok()
    }

    /// The proxy's start failed (`why`): every OAuth server reads as not
    /// running from now on.
    pub fn start_failed(&self, why: String) {
        *locked(&self.failed) = Some(why);
    }

    /// Revoke `what` now when the proxy runs; while it starts, once it
    /// has ([`Self::install`]). After a failed start nothing serves the
    /// routes; they stay in the file, leading to a sandbox or a server
    /// that is gone.
    fn revoke(&self, what: Revoke) -> Result<(), ApiError> {
        let mut pending = locked(&self.pending);
        match self.get() {
            Some(b) => match &what {
                Revoke::Sandbox(s) => b.routes.revoke_sandbox(s),
                Revoke::Entry(id) => b.routes.revoke_entry(id),
            },
            None => {
                pending.push(what);
                Ok(())
            }
        }
    }

    /// Drop every route of `sandbox` (it is gone): now, or once the
    /// proxy has started.
    pub fn revoke_sandbox(&self, sandbox: &str) -> Result<(), ApiError> {
        self.revoke(Revoke::Sandbox(sandbox.to_string()))
    }

    /// Whether the proxy is still starting (not in place, not failed).
    pub fn starting(&self) -> bool {
        self.get().is_none() && locked(&self.failed).is_none()
    }

    fn not_running(&self) -> String {
        locked(&self.failed)
            .clone()
            .unwrap_or_else(|| STARTING.to_string())
    }

    fn signing_in(&self) -> MutexGuard<'_, HashMap<String, SignInRun>> {
        locked(&self.signing_in)
    }

    /// Entry `id`'s status now (reads the vault: call off the async
    /// runtime). "Signing in" only while a sign-in is really under way
    /// here, so a view that lost track (a reloaded WebView) reads the truth.
    pub fn status(&self, id: &str) -> McpAuthStatus {
        if self.signing_in().contains_key(id) {
            return McpAuthStatus::signing_in(id);
        }
        match self.get() {
            Some(b) => auth_status(id, &b.keeper.state(id)),
            None if self.starting() => McpAuthStatus::starting(id),
            None => McpAuthStatus::error(id, self.not_running()),
        }
    }

    /// Taken when a sign-in starts; [`Self::save_sign_in`] keeps the result
    /// only if no sign-out of `id` happened since.
    pub fn sign_in_ticket(&self, id: &str) -> u64 {
        locked(&self.sign_outs).get(id).copied().unwrap_or(0)
    }

    /// Start a sign-in of `id`: its ticket ([`Self::sign_in_ticket`]) is
    /// taken first, then the entry read by `read`, so a sign-out or an edit
    /// that drops the sign-in from then on voids it. `None` when one is
    /// already under way; refused (and not left under way) when the proxy
    /// isn't running or the entry can't sign in. The caller takes `id` out
    /// of the sign-ins under way when it ends.
    pub fn begin_sign_in(
        &self,
        id: &str,
        read: impl FnOnce() -> Result<McpEntry, ApiError>,
    ) -> Result<Option<(McpEntry, u64, SignInRun)>, ApiError> {
        if self.get().is_none() {
            return Err(conflict(self.not_running()));
        }
        let run = {
            let mut under_way = self.signing_in();
            if under_way.contains_key(id) {
                return Ok(None);
            }
            let mut n = locked(&self.runs);
            *n += 1;
            let run = SignInRun {
                run: *n,
                cancel: Arc::new(Notify::new()),
            };
            under_way.insert(id.to_string(), run.clone());
            run
        };
        let ticket = self.sign_in_ticket(id);
        let entry = read().and_then(|e| {
            if e.auth.is_oauth() {
                Ok(e)
            } else {
                Err(conflict(format!(
                    "{} doesn't sign in with OAuth. Choose OAuth under Sign-in and save it first.",
                    e.name
                )))
            }
        });
        match entry {
            Ok(e) => Ok(Some((e, ticket, run))),
            Err(err) => {
                self.end_sign_in(id, &run);
                Err(err)
            }
        }
    }

    /// `run` of `id` ended: it is no longer under way (a newer run of `id`
    /// started after a cancel is left alone).
    pub fn end_sign_in(&self, id: &str, run: &SignInRun) {
        let mut under_way = self.signing_in();
        if under_way.get(id).is_some_and(|r| r.run == run.run) {
            under_way.remove(id);
        }
    }

    /// Cancel the sign-in of `id` under way: it is no longer under way, its
    /// flow is stopped (its listener closed) and a result it still brings
    /// is not kept (the sign-out ticket moves on, see
    /// [`Self::save_sign_in`]). `false`, changing nothing, when none is.
    pub fn cancel_sign_in(&self, id: &str) -> bool {
        let Some(run) = self.signing_in().remove(id) else {
            return false;
        };
        *locked(&self.sign_outs).entry(id.to_string()).or_insert(0) += 1;
        // A permit is kept if the flow isn't waiting yet.
        run.cancel.notify_one();
        true
    }

    /// Keep a finished sign-in: `false` (nothing saved) when `id` was signed
    /// out (or deleted, or its URL moved) after `ticket` was taken.
    pub fn save_sign_in(&self, id: &str, ticket: u64, grant: Grant) -> Result<bool, String> {
        // Held across the save, so a sign-out lands either before (and wins
        // here) or after (and deletes this grant).
        let outs = locked(&self.sign_outs);
        if outs.get(id).copied().unwrap_or(0) != ticket {
            return Ok(false);
        }
        let broker = self.get().ok_or_else(|| self.not_running())?;
        broker.keeper.signed_in(id, grant)?;
        Ok(true)
    }

    /// Sign out of `id`: its grant is deleted (routes stay: signing in
    /// again needs no change in the sandboxes). Without a running proxy the
    /// grant is deleted from `vault` directly.
    pub fn forget(&self, vault: &dyn SecretStore, id: &str) -> Result<(), String> {
        *locked(&self.sign_outs).entry(id.to_string()).or_insert(0) += 1;
        match self.get() {
            Some(b) => b.keeper.forget(id),
            None => vault.remove(&grant_account(id)).map(|_| ()),
        }
    }

    /// `id` was deleted, stopped signing in, or moved to another origin
    /// ([`crate::mcp_broker::drops_sign_in`]): its grant is deleted and its
    /// routes revoked in every sandbox (while the proxy starts: once it
    /// has). After a failed start only the grant goes (its routes then lead
    /// nowhere: no grant, no entry or one that no longer matches it, and
    /// the proxy checks both).
    pub fn drop_entry(&self, vault: &dyn SecretStore, id: &str) -> Result<(), String> {
        self.forget(vault, id)?;
        self.revoke(Revoke::Entry(id.to_string()))
            .map_err(|e| e.message)
    }
}

/// [`BROKER_EVENT`]: the proxy's start ended (started or failed); `notes`
/// may be empty. Every view reads the sign-ins again on it.
fn emit_notes(app: &AppHandle, notes: &BrokerNotes) {
    if let Err(e) = app.emit(BROKER_EVENT, notes) {
        eprintln!("nanosb-desktop: failed to emit {BROKER_EVENT}: {e}");
    }
}

fn emit(app: &AppHandle, status: &McpAuthStatus) {
    if let Err(e) = app.emit(AUTH_EVENT, status) {
        eprintln!("nanosb-desktop: failed to emit {AUTH_EVENT}: {e}");
    }
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn entry(app: &AppHandle, id: &str) -> Result<McpEntry, ApiError> {
    app.state::<SettingsStore>()
        .read(|s| s.mcp.entries.iter().find(|e| e.id == id).cloned())
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                format!("MCP server {id} no longer exists"),
            )
        })
}

/// Start the broker on Tauri's runtime (at launch). Until it is in place
/// every OAuth server reads as starting ([`McpAuthState::Starting`]). On
/// success its sign-in changes go to the WebView; a move to another port,
/// or a `routes.json` set aside, re-applies MCP to the sandboxes that need
/// new routes ([`reapply_after_start`]). [`BROKER_EVENT`] goes out when the
/// start ends, either way (with what there is to tell, maybe nothing), so
/// views read the sign-ins again. A failure is kept: every OAuth server
/// then reads as [`NOT_RUNNING`].
///
/// [`McpAuthState::Starting`]: crate::mcp_broker::McpAuthState::Starting
pub fn start(app: &AppHandle, home: PathBuf) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let vault = app.state::<Vault>().inner().clone();
        let lookup: EntryLookup = {
            let app = app.clone();
            // Found under the settings lock; only that entry is cloned.
            Arc::new(move |id: &str| {
                app.state::<SettingsStore>()
                    .read(|s| s.mcp.entries.iter().find(|e| e.id == id).cloned())
            })
        };
        let started = {
            let settings = app.state::<SettingsStore>();
            Broker::start(&home, vault, &settings, lookup).await
        };
        let slot = app.state::<McpBroker>();
        let (broker, note) = match started {
            Ok(b) => b,
            Err(e) => {
                eprintln!("nanosb-desktop: {}", e.message);
                slot.start_failed(e.message);
                // Views showed "starting": they read the failure now.
                emit_notes(&app, &BrokerNotes::default());
                return;
            }
        };
        let mut events = broker.keeper.subscribe();
        let notes = broker.notes(note);
        // After a move every sandbox with routes; after routes.json was
        // set aside (its routes went with it) every sandbox whose record
        // has a signed-in server: re-applied, they get new routes.
        let reapply = reapply_after_start(
            &notes,
            broker.routes.sandboxes(),
            &home,
            &mcp_store::list(&app.state::<SettingsStore>()),
        );
        if !slot.install(broker) {
            return;
        }
        if !notes.is_empty() {
            *locked(&slot.notes) = notes.clone();
        }
        // Always: views that read "starting" read every sign-in again.
        emit_notes(&app, &notes);
        if !reapply.is_empty() {
            let app = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                reapply_moved(&reapply, |s| {
                    if let Err(e) = super::mcp::reapply(&app, &home, s) {
                        eprintln!("nanosb-desktop: {s}: MCP servers not re-applied: {e}");
                    }
                });
            });
        }
        loop {
            match events.recv().await {
                Ok((id, state)) => emit(&app, &auth_status(&id, &state)),
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// The client to sign in with: the entry's own OAuth app (its secret from
/// the vault), else `None` (the app registers itself on every sign-in:
/// `sign_in_flow`).
fn own_client(app: &AppHandle, e: &McpEntry) -> Result<Option<ClientCreds>, ApiError> {
    let McpAuth::OAuth {
        client_id: Some(client_id),
        client_secret_id,
        ..
    } = &e.auth
    else {
        return Ok(None);
    };
    let client_secret = match client_secret_id {
        None => None,
        Some(sid) => Some(
            app.state::<Vault>()
                .get(&mcp_store::secret_account(sid))
                .map_err(|err| {
                    conflict(format!(
                        "{}: the secret store can't be read ({err})",
                        e.name
                    ))
                })?
                .ok_or_else(|| {
                    conflict(format!(
                        "{}: the client secret is not in the secret store. Edit the server and type it again.",
                        e.name
                    ))
                })?,
        ),
    };
    Ok(Some(ClientCreds {
        client_id: client_id.clone(),
        client_secret,
    }))
}

/// Discover, open the browser, wait for it, and keep the sign-in.
async fn sign_in_flow(app: &AppHandle, e: McpEntry, ticket: u64) -> Result<(), ApiError> {
    let (McpTransportSetting::Http { url, .. } | McpTransportSetting::Sse { url, .. }) =
        &e.transport
    else {
        return Err(conflict(format!(
            "{} is not a remote server, so it can't sign in",
            e.name
        )));
    };
    let url = Url::parse(url).map_err(|err| conflict(format!("{}: URL: {err}", e.name)))?;
    let client = {
        let (app, e) = (app.clone(), e.clone());
        blocking(move || own_client(&app, &e)).await?
    };
    let http = http_client();
    let mut plan = discover(&http, &url)
        .await
        .map_err(|err| conflict(format!("{}: {err}", e.name)))?;
    if let McpAuth::OAuth { scopes, .. } = &e.auth {
        if !scopes.is_empty() {
            plan.scopes = scopes.clone();
        }
    }
    // Every Connect and Reconnect registers the app again (each sign-in
    // listens on a new loopback port, so a stored client's redirect URI
    // would not match), unless the entry names the user's own OAuth app.
    let opener = app.clone();
    let (client, tokens) = sign_in(
        &http,
        &plan,
        client,
        move |u: &Url| {
            if !matches!(u.scheme(), "https" | "http") {
                return Err(format!(
                    "the server's sign-in page is not a web address ({})",
                    u.scheme()
                ));
            }
            opener
                .opener()
                .open_url(u.as_str(), None::<&str>)
                .map_err(|err| format!("the browser can't be opened: {err}"))
        },
        SIGN_IN_TIMEOUT,
    )
    .await
    .map_err(|err| conflict(format!("{}: {err}", e.name)))?;
    let grant = Grant {
        issuer: plan.issuer,
        token_endpoint: plan.token_endpoint,
        resource: plan.resource,
        client,
        tokens,
    };
    let app = app.clone();
    blocking(move || {
        let kept = app
            .state::<McpBroker>()
            .save_sign_in(&e.id, ticket, grant)
            .map_err(|err| conflict(format!("{}: the sign-in can't be saved ({err})", e.name)))?;
        if kept {
            Ok(())
        } else {
            Err(conflict(format!(
                "{}: signed out while the browser was open, so this sign-in was not kept",
                e.name
            )))
        }
    })
    .await
}

/// Takes `run` of `id` out of the sign-ins under way when dropped (also on
/// a panic or a cancelled command).
struct SigningIn {
    app: AppHandle,
    id: String,
    run: SignInRun,
}

impl Drop for SigningIn {
    fn drop(&mut self) {
        self.app
            .state::<McpBroker>()
            .end_sign_in(&self.id, &self.run);
    }
}

// ── Commands ──────────────────────────────────────────────────────────────

/// The sign-in status of every OAuth server in the store.
#[tauri::command]
pub async fn mcp_auth_status(app: AppHandle) -> Result<Vec<McpAuthStatus>, ApiError> {
    blocking(move || {
        let slot = app.state::<McpBroker>();
        Ok(mcp_store::list(&app.state::<SettingsStore>())
            .iter()
            .filter(|e| e.auth.is_oauth())
            .map(|e| slot.status(&e.id))
            .collect())
    })
    .await
}

/// Try again after a refresh failed ([`McpAuthState::RefreshFailed`]):
/// the stored sign-in is refreshed now if it needs it (no token crosses
/// IPC), and every view gets the state it ends in.
///
/// [`McpAuthState::RefreshFailed`]: crate::mcp_broker::McpAuthState::RefreshFailed
#[tauri::command]
pub async fn mcp_auth_retry(app: AppHandle, id: String) -> Result<McpAuthStatus, ApiError> {
    let keeper = {
        let slot = app.state::<McpBroker>();
        match slot.get() {
            Some(b) => b.keeper.clone(),
            None => return Err(conflict(slot.not_running())),
        }
    };
    // The token itself is dropped here: only the state it leaves matters.
    let _ = keeper.bearer(&id).await;
    let status = {
        let (app, id) = (app.clone(), id.clone());
        blocking(move || Ok(app.state::<McpBroker>().status(&id))).await?
    };
    emit(&app, &status);
    Ok(status)
}

/// Sign in to OAuth server `id` in the system browser (5 minutes at most).
/// A sign-in already under way for it returns its status.
#[tauri::command]
pub async fn mcp_sign_in(app: AppHandle, id: String) -> Result<McpAuthStatus, ApiError> {
    // The ticket before the entry (a sign-out from then on voids this
    // sign-in); the settings are in memory, so this does not block.
    let begun = app
        .state::<McpBroker>()
        .begin_sign_in(&id, || entry(&app, &id))?;
    let Some((e, ticket, run)) = begun else {
        return Ok(McpAuthStatus::signing_in(&id));
    };
    let guard = SigningIn {
        app: app.clone(),
        id: id.clone(),
        run: run.clone(),
    };
    emit(&app, &McpAuthStatus::signing_in(&id));
    let result = run.or_cancelled(sign_in_flow(&app, e, ticket)).await;
    drop(guard);
    let status = {
        let (app, id) = (app.clone(), id.clone());
        blocking(move || Ok(app.state::<McpBroker>().status(&id))).await?
    };
    finish_sign_in(result, status, |s| emit(&app, s))
}

/// How a sign-in ends: the server's state goes to every view, also after a
/// cancel (`None`). `mcp_sign_in_cancel` told them already, but a cancel
/// that landed between the start and the first "signing in" event would
/// otherwise leave that event the last one.
pub fn finish_sign_in(
    result: Option<Result<(), ApiError>>,
    status: McpAuthStatus,
    emit: impl FnOnce(&McpAuthStatus),
) -> Result<McpAuthStatus, ApiError> {
    emit(&status);
    match result {
        None | Some(Ok(())) => Ok(status),
        Some(Err(e)) => Err(e),
    }
}

/// Cancel the sign-in of server `id` under way (the browser was left, or
/// the row removed): its listener closes, nothing it brings is kept, and
/// every view gets the server's real state. Nothing under way: its status.
#[tauri::command]
pub async fn mcp_sign_in_cancel(app: AppHandle, id: String) -> Result<McpAuthStatus, ApiError> {
    blocking(move || {
        let slot = app.state::<McpBroker>();
        let cancelled = slot.cancel_sign_in(&id);
        let status = slot.status(&id);
        if cancelled {
            emit(&app, &status);
        }
        Ok(status)
    })
    .await
}

/// What the broker's start had to tell at this launch (the WebView asks
/// once it listens for [`BROKER_EVENT`], which may have gone out before it
/// loaded): a move to another port, a `routes.json` moved aside or left
/// unreadable. Empty when there is nothing.
#[tauri::command]
pub fn mcp_broker_notes(app: AppHandle) -> BrokerNotes {
    locked(&app.state::<McpBroker>().notes).clone()
}

/// Sign out of server `id`: its stored sign-in is deleted.
#[tauri::command]
pub async fn mcp_sign_out(app: AppHandle, id: String) -> Result<McpAuthStatus, ApiError> {
    blocking(move || {
        if !crate::entry_store::valid_id(&id) {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("MCP server {id} no longer exists"),
            ));
        }
        let slot = app.state::<McpBroker>();
        let vault = app.state::<Vault>();
        slot.forget(vault.inner(), &id)
            .map_err(|err| conflict(format!("The sign-in can't be deleted ({err})")))?;
        let status = slot.status(&id);
        emit(&app, &status);
        Ok(status)
    })
    .await
}
