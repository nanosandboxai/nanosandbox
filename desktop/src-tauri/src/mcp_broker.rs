//! The MCP sign-in broker inside the app: OAuth sign-in to remote MCP
//! servers and the proxy sandboxes reach them through
//! ([`nanosb_mcp_broker`], which has no Tauri dependency).
//!
//! - **Tokens** belong to a store entry ([`crate::mcp_store::McpEntry`] with
//!   [`McpAuth::OAuth`]), not to a sandbox: [`VaultGrants`] keeps each one
//!   in the app's encrypted store as `mcp-oauth:<entry id>` (flat JSON:
//!   `{issuer, token_endpoint, client_id, client_secret?, refresh_token?,
//!   access_token, expires_ms, scope, resource}`).
//! - **Routes**: each (sandbox, entry) pair gets a random 64-hex token; the
//!   guest reaches the server at [`guest_url`]
//!   (`http://192.168.127.254:<port>/r/<token><upstream path>`, gvproxy's
//!   alias for the Mac's loopback). [`RouteFile`] keeps them in memory and in
//!   `$NANOSB_HOME/desktop/mcp-broker/routes.json` (version 1,
//!   `{version, port, routes: {<token>: {sandbox, entry_id}}}`, 0600 in a
//!   0700 folder, atomic writes). A route's upstream origin and headers are
//!   read from the entry each time, so a header edit or a delete takes
//!   effect at once (a path change needs Apply: the agent's file has it).
//! - **Port**: the proxy binds `127.0.0.1` only, on `settings.json`
//!   `mcp.broker.port`; the OS chooses it on the first start. When that port
//!   is taken at a later start the proxy moves ([`StartNote::Moved`]) and
//!   the app re-applies MCP to every sandbox with routes; after a
//!   `routes.json` set aside, to every sandbox whose record has a signed-in
//!   server ([`reapply_after_start`], [`reapply_moved`]).

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use nanosb_mcp_broker::{
    new_route_token, token_eq, AuthState, ClientCreds, Grant, GrantStore, Keeper, Proxy, Route,
    RouteTable, TokenSet, ROUTE_TOKEN_LEN,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use url::Url;

pub use crate::dto::{
    McpAuthState, McpAuthStatus, MCP_AUTH_EVENT as AUTH_EVENT, MCP_BROKER_EVENT as BROKER_EVENT,
};
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::mcp_store::{BrokerRoute, McpAuth, McpEntry, McpTransportSetting};
use crate::settings_store::SettingsStore;
use crate::vault::VaultStore;

/// The guest's name for the Mac's loopback (gvproxy's NAT alias).
pub const GUEST_HOST: &str = "192.168.127.254";

/// The routes file's format.
pub const ROUTES_VERSION: u32 = 1;

/// Finds a store entry by id (the app reads `settings.json`'s current list).
pub type EntryLookup = Arc<dyn Fn(&str) -> Option<McpEntry> + Send + Sync>;

/// `http://192.168.127.254:<port>/r/<token><path>[?query]`: the URL an
/// agent in a sandbox uses for `upstream` (the proxy keeps the upstream's
/// origin and takes the path from the request).
pub fn guest_url(port: u16, token: &str, upstream: &Url) -> String {
    let mut out = format!("http://{GUEST_HOST}:{port}/r/{token}{}", upstream.path());
    if let Some(q) = upstream.query() {
        out.push('?');
        out.push_str(q);
    }
    out
}

/// `$NANOSB_HOME/desktop/mcp-broker/routes.json`.
pub fn routes_path(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home)
        .join("mcp-broker")
        .join("routes.json")
}

/// The vault account of entry `id`'s sign-in.
pub fn grant_account(id: &str) -> String {
    format!("mcp-oauth:{id}")
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

// ── Grants in the vault ───────────────────────────────────────────────────

/// Sign-ins kept in the app's encrypted store (account `mcp-oauth:<id>`).
pub struct VaultGrants(pub Arc<VaultStore>);

/// A grant as the vault holds it (the design's flat form).
#[derive(Serialize, Deserialize)]
struct StoredGrant {
    issuer: Url,
    token_endpoint: Url,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh_token: Option<String>,
    access_token: String,
    expires_ms: u64,
    #[serde(default)]
    scope: String,
    resource: Url,
}

impl GrantStore for VaultGrants {
    fn load(&self, entry_id: &str) -> Result<Option<Grant>, String> {
        let Some(raw) = self.0.get(&grant_account(entry_id))? else {
            return Ok(None);
        };
        // Never the parser's message: it can quote the value.
        let g: StoredGrant = serde_json::from_str(&raw)
            .map_err(|_| "the saved sign-in can't be read; sign in again".to_string())?;
        Ok(Some(Grant {
            issuer: g.issuer,
            token_endpoint: g.token_endpoint,
            resource: g.resource,
            client: ClientCreds {
                client_id: g.client_id,
                client_secret: g.client_secret,
            },
            tokens: TokenSet {
                access_token: g.access_token,
                refresh_token: g.refresh_token,
                expires_ms: g.expires_ms,
                scope: g.scope,
            },
        }))
    }

    fn save(&self, entry_id: &str, g: &Grant) -> Result<(), String> {
        let stored = StoredGrant {
            issuer: g.issuer.clone(),
            token_endpoint: g.token_endpoint.clone(),
            client_id: g.client.client_id.clone(),
            client_secret: g.client.client_secret.clone(),
            refresh_token: g.tokens.refresh_token.clone(),
            access_token: g.tokens.access_token.clone(),
            expires_ms: g.tokens.expires_ms,
            scope: g.tokens.scope.clone(),
            resource: g.resource.clone(),
        };
        let raw = zeroize::Zeroizing::new(
            serde_json::to_string(&stored).map_err(|_| "the sign-in can't be saved".to_string())?,
        );
        self.0.set(&grant_account(entry_id), &raw)
    }

    fn delete(&self, entry_id: &str) -> Result<(), String> {
        self.0.remove(&grant_account(entry_id)).map(|_| ())
    }
}

// ── Routes ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RouteRec {
    sandbox: String,
    entry_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RoutesDoc {
    version: u32,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    routes: BTreeMap<String, RouteRec>,
}

fn no_route(entry: &McpEntry) -> ApiError {
    conflict(format!(
        "{} doesn't sign in with OAuth in the app, so it has no route through the app",
        entry.name
    ))
}

/// Where a route goes: the entry's URL and its non-secret headers. `None`
/// unless the entry signs in with OAuth over HTTP or SSE.
fn route_target(entry: &McpEntry) -> Option<(Url, Vec<(String, String)>)> {
    if !matches!(entry.auth, McpAuth::OAuth { .. }) {
        return None;
    }
    let (McpTransportSetting::Http { url, headers } | McpTransportSetting::Sse { url, headers }) =
        &entry.transport
    else {
        return None;
    };
    let url = Url::parse(url).ok()?;
    let headers = headers
        .iter()
        .filter(|i| !i.secret())
        .filter_map(|i| {
            let v = i.value.as_deref()?;
            let v = match &i.format {
                Some(f) => f.replacen("{}", v, 1),
                None => v.to_string(),
            };
            Some((i.key.clone(), v))
        })
        .collect();
    Some((url, headers))
}

/// The routes: in memory for the proxy ([`RouteTable`]) and on disk.
///
/// A file that can't be parsed, or that a newer app wrote, is moved aside
/// to `routes.json.bad-<ms>` before anything writes ([`BrokerNotes`] says
/// so); a file that can't be read at all is left alone and no route is
/// written until the app starts again.
pub struct RouteFile {
    path: PathBuf,
    lookup: EntryLookup,
    doc: Mutex<RoutesDoc>,
    /// Serializes changes: held across the file write, which `doc` never is
    /// (the proxy reads `doc` on every request).
    write: Mutex<()>,
    /// Where an unusable file was moved at open.
    set_aside: Option<PathBuf>,
    /// Why the file can't be read (it is never written then).
    broken: Option<String>,
}

fn epoch_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

impl RouteFile {
    /// The routes saved under `home`. `lookup` gives a route's entry when it
    /// is used. A route token that is not 64 hex characters is dropped.
    pub fn open(home: &Path, lookup: EntryLookup) -> Self {
        let path = routes_path(home);
        let mut set_aside = None;
        let mut broken = None;
        let unusable = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<RoutesDoc>(&bytes) {
                Ok(d) if d.version == ROUTES_VERSION => Ok(d),
                Ok(d) => Err(format!(
                    "it has format {} (this app reads {ROUTES_VERSION})",
                    d.version
                )),
                Err(e) => Err(format!("it is not valid ({e})")),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(RoutesDoc::default()),
            Err(e) => {
                broken = Some(format!(
                    "{} can't be read ({e}); sandboxes can't get new routes to signed-in MCP servers until it can",
                    path.display()
                ));
                Ok(RoutesDoc::default())
            }
        };
        let mut doc = match unusable {
            Ok(d) => d,
            Err(why) => {
                let mut name = path.as_os_str().to_owned();
                name.push(format!(".bad-{}", epoch_ms()));
                let aside = PathBuf::from(name);
                match std::fs::rename(&path, &aside) {
                    Ok(()) => {
                        eprintln!(
                            "nanosb-desktop: {}: {why}; moved to {}",
                            path.display(),
                            aside.display()
                        );
                        set_aside = Some(aside);
                    }
                    Err(e) => {
                        broken = Some(format!(
                            "{} can't be used ({why}) or moved aside ({e})",
                            path.display()
                        ));
                    }
                }
                RoutesDoc::default()
            }
        };
        if let Some(b) = &broken {
            eprintln!("nanosb-desktop: {b}");
        }
        doc.version = ROUTES_VERSION;
        doc.routes.retain(|t, _| {
            t.len() == ROUTE_TOKEN_LEN && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        });
        Self {
            path,
            lookup,
            doc: Mutex::new(doc),
            write: Mutex::new(()),
            set_aside,
            broken,
        }
    }

    fn lock(&self) -> MutexGuard<'_, RoutesDoc> {
        self.doc.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn writer(&self) -> MutexGuard<'_, ()> {
        self.write.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Write `doc` (call with [`Self::writer`] held, `doc` unlocked).
    fn save(&self, doc: &RoutesDoc) -> Result<(), ApiError> {
        if let Some(b) = &self.broken {
            return Err(conflict(b.clone()));
        }
        let fail = |e: std::io::Error| {
            ApiError::internal(format!("could not save {}: {e}", self.path.display()))
        };
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        private_dir(dir).map_err(fail)?;
        let bytes = serde_json::to_vec_pretty(doc)
            .map_err(|e| ApiError::internal(format!("routes: {e}")))?;
        crate::sandbox_skills::write_atomic_mode(&self.path, &bytes, 0o600).map_err(fail)
    }

    /// The port saved with the routes (0: none yet).
    pub fn port(&self) -> u16 {
        self.lock().port
    }

    fn set_port(&self, port: u16) -> Result<(), ApiError> {
        let _w = self.writer();
        let snapshot = {
            let doc = self.lock();
            if doc.port == port && self.path.exists() {
                return Ok(());
            }
            RoutesDoc {
                port,
                ..doc.clone()
            }
        };
        self.save(&snapshot)?;
        self.lock().port = port;
        Ok(())
    }

    /// What the start has to tell (with the proxy's own `note`).
    pub fn notes(&self, note: StartNote) -> BrokerNotes {
        BrokerNotes {
            moved: matches!(note, StartNote::Moved { .. }).then_some(note),
            routes_set_aside: self.set_aside.as_ref().map(|p| p.display().to_string()),
            routes_error: self.broken.clone(),
        }
    }

    /// The token of `sandbox`'s route to `entry`: the existing one, or a new
    /// one saved first (kept only once the file has it). Refused unless
    /// `entry` signs in with OAuth over HTTP or SSE.
    pub fn route_for(&self, sandbox: &str, entry: &McpEntry) -> Result<String, ApiError> {
        if route_target(entry).is_none() {
            return Err(no_route(entry));
        }
        let _w = self.writer();
        let (token, snapshot) = {
            let doc = self.lock();
            if let Some((t, _)) = doc
                .routes
                .iter()
                .find(|(_, r)| r.sandbox == sandbox && r.entry_id == entry.id)
            {
                return Ok(t.clone());
            }
            let token = new_route_token();
            let mut snapshot = doc.clone();
            snapshot.routes.insert(
                token.clone(),
                RouteRec {
                    sandbox: sandbox.to_string(),
                    entry_id: entry.id.clone(),
                },
            );
            (token, snapshot)
        };
        self.save(&snapshot)?;
        *self.lock() = snapshot;
        Ok(token)
    }

    /// Drop the routes `keep` refuses: gone from memory at once, then saved.
    fn revoke_where(&self, keep: impl Fn(&RouteRec) -> bool) -> Result<(), ApiError> {
        let _w = self.writer();
        let snapshot = {
            let mut doc = self.lock();
            let before = doc.routes.len();
            doc.routes.retain(|_, r| keep(r));
            if doc.routes.len() == before {
                return Ok(());
            }
            doc.clone()
        };
        self.save(&snapshot)
    }

    /// Drop every route of `sandbox`.
    pub fn revoke_sandbox(&self, sandbox: &str) -> Result<(), ApiError> {
        self.revoke_where(|r| r.sandbox != sandbox)
    }

    /// Drop `sandbox`'s route to store entry `entry_id` (no longer picked).
    pub fn revoke(&self, sandbox: &str, entry_id: &str) -> Result<(), ApiError> {
        self.revoke_where(|r| r.sandbox != sandbox || r.entry_id != entry_id)
    }

    /// The store entries `sandbox` has routes to, sorted.
    pub fn entries_of(&self, sandbox: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .lock()
            .routes
            .values()
            .filter(|r| r.sandbox == sandbox)
            .map(|r| r.entry_id.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Drop every route to store entry `entry_id`, in every sandbox.
    pub fn revoke_entry(&self, entry_id: &str) -> Result<(), ApiError> {
        self.revoke_where(|r| r.entry_id != entry_id)
    }

    /// The sandboxes with at least one route, sorted.
    pub fn sandboxes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .lock()
            .routes
            .values()
            .map(|r| r.sandbox.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

impl RouteTable for RouteFile {
    fn get(&self, token: &str) -> Option<Route> {
        // Compare against every route so the time does not say which one
        // (or whether any) matched.
        let rec = {
            let doc = self.lock();
            let mut found = None;
            for (t, r) in doc.routes.iter() {
                if token_eq(t, token) {
                    found = Some(r.clone());
                }
            }
            found?
        };
        let entry = (self.lookup)(&rec.entry_id)?;
        let (upstream, headers) = route_target(&entry)?;
        Some(Route {
            sandbox: rec.sandbox,
            entry_id: rec.entry_id,
            upstream,
            headers,
        })
    }
}

// ── The broker ────────────────────────────────────────────────────────────

/// How the proxy's start went (payload of [`BROKER_EVENT`] when it moved).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum StartNote {
    /// On the saved port (or the first port the OS chose).
    Same,
    /// The saved port was taken: the proxy listens on `to` now, and
    /// sandboxes that use signed-in servers need a restart.
    Moved { from: u16, to: u16 },
}

/// What the broker's start has to tell the person (payload of
/// [`BROKER_EVENT`], and of `mcp_broker_notes` for a WebView that loaded
/// after it went out).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct BrokerNotes {
    /// The proxy moved to another port ([`StartNote::Moved`]): sandboxes
    /// that use signed-in servers need a restart.
    pub moved: Option<StartNote>,
    /// `routes.json` couldn't be used and was moved to this path: the app
    /// re-applies MCP to the sandboxes that use signed-in servers
    /// ([`reapply_after_start`]); running ones need a restart.
    pub routes_set_aside: Option<String>,
    /// `routes.json` can't be read and is left as it is: no new route is
    /// written (the proxy isn't usable for new sandboxes) until it can.
    pub routes_error: Option<String>,
}

impl BrokerNotes {
    pub fn is_empty(&self) -> bool {
        self.moved.is_none() && self.routes_set_aside.is_none() && self.routes_error.is_none()
    }
}

/// Whether saving `old` as `new` (`None`: deleted) must drop its sign-in
/// and routes: it signed in with OAuth, and now it is gone, no longer signs
/// in, or its URL is on another origin (the token was issued for the old
/// server and must never reach a new one).
pub fn drops_sign_in(old: &McpEntry, new: Option<&McpEntry>) -> bool {
    if !old.auth.is_oauth() {
        return false;
    }
    let Some(new) = new else {
        return true;
    };
    if !new.auth.is_oauth() {
        return true;
    }
    let origin = |e: &McpEntry| match &e.transport {
        McpTransportSetting::Http { url, .. } | McpTransportSetting::Sse { url, .. } => {
            Url::parse(url).ok().map(|u| u.origin())
        }
        McpTransportSetting::Stdio { .. } => None,
    };
    match (origin(old), origin(new)) {
        (Some(a), Some(b)) => a != b,
        _ => true,
    }
}

/// The running proxy, its routes and the sign-ins.
pub struct Broker {
    pub port: u16,
    pub routes: Arc<RouteFile>,
    pub keeper: Arc<Keeper>,
    proxy: Proxy,
}

impl Broker {
    /// Start the proxy on `127.0.0.1`: on the saved port, else (taken) on a
    /// new one the OS chooses; the port is saved in `settings`
    /// (`mcp.broker.port`) and in the routes file.
    pub async fn start(
        home: &Path,
        vault: Arc<VaultStore>,
        settings: &SettingsStore,
        lookup: EntryLookup,
    ) -> Result<(Broker, StartNote), ApiError> {
        let routes = Arc::new(RouteFile::open(home, lookup));
        let keeper = Arc::new(Keeper::new(
            Arc::new(VaultGrants(vault)),
            nanosb_mcp_broker::http_client(),
        ));
        let saved = settings
            .get()
            .mcp
            .broker
            .port
            .filter(|p| *p != 0)
            .or(Some(routes.port()).filter(|p| *p != 0));
        let bind = |port: u16| {
            Proxy::bind(
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                routes.clone() as Arc<dyn RouteTable>,
                keeper.clone(),
                nanosb_mcp_broker::upstream_client(),
            )
        };
        let failed = |e: std::io::Error| {
            ApiError::internal(format!(
                "The app's MCP sign-in proxy isn't running: it can't listen on 127.0.0.1 ({e})"
            ))
        };
        let (proxy, note) = match saved {
            None => (bind(0).await.map_err(failed)?, StartNote::Same),
            Some(from) => match bind(from).await {
                Ok(p) => (p, StartNote::Same),
                Err(e) if e.kind() == ErrorKind::AddrInUse => {
                    let p = bind(0).await.map_err(failed)?;
                    let to = p.local_addr().port();
                    (p, StartNote::Moved { from, to })
                }
                Err(e) => return Err(failed(e)),
            },
        };
        let port = proxy.local_addr().port();
        if settings.get().mcp.broker.port != Some(port) {
            if let Err(e) =
                settings.update(&serde_json::json!({ "mcp": { "broker": { "port": port } } }))
            {
                eprintln!("nanosb-desktop: the MCP sign-in proxy's port was not saved: {e}");
            }
        }
        if let Err(e) = routes.set_port(port) {
            eprintln!("nanosb-desktop: {e}");
        }
        Ok((
            Broker {
                port,
                routes,
                keeper,
                proxy,
            },
            note,
        ))
    }

    /// Where `sandbox` reaches `entry` through the proxy: the guest URL of
    /// its route (made and saved when new). Refused unless `entry` signs in
    /// with OAuth over HTTP or SSE.
    pub fn route(&self, sandbox: &str, entry: &McpEntry) -> Result<BrokerRoute, ApiError> {
        let token = self.routes.route_for(sandbox, entry)?;
        let (upstream, _) = route_target(entry).ok_or_else(|| no_route(entry))?;
        Ok(BrokerRoute {
            url: guest_url(self.port, &token, &upstream),
        })
    }

    /// [`Self::route`] as a check only: no route is made (the URL carries
    /// no token).
    pub fn check_route(&self, entry: &McpEntry) -> Result<BrokerRoute, ApiError> {
        let (upstream, _) = route_target(entry).ok_or_else(|| no_route(entry))?;
        Ok(BrokerRoute {
            url: guest_url(self.port, "", &upstream),
        })
    }

    /// What the start has to tell, with its `note`.
    pub fn notes(&self, note: StartNote) -> BrokerNotes {
        self.routes.notes(note)
    }

    /// Stop the proxy (requests in flight are cut off).
    pub async fn shutdown(self) {
        self.proxy.shutdown().await;
    }
}

/// The sandboxes to re-apply MCP to once the proxy started with `notes`:
/// after a move to another port, those with routes (`with_routes`); after
/// `routes.json` was set aside (its routes went with it), every sandbox
/// whose saved record under `home` has a signed-in server
/// ([`crate::sandbox_mcp::routed`]). Re-applied, each gets new routes and
/// a running one is marked for a restart. Sorted, each once.
pub fn reapply_after_start(
    notes: &BrokerNotes,
    with_routes: Vec<String>,
    home: &Path,
    entries: &[McpEntry],
) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    if notes.moved.is_some() {
        out.extend(with_routes);
    }
    if notes.routes_set_aside.is_some() {
        out.extend(crate::sandbox_mcp::sandboxes(home).into_iter().filter(|s| {
            match crate::sandbox_mcp::load(home, s) {
                Ok(Some(r)) => !crate::sandbox_mcp::routed(entries, &r).is_empty(),
                _ => false,
            }
        }));
    }
    out.into_iter().collect()
}

/// After [`StartNote::Moved`] (or a set-aside `routes.json`,
/// [`reapply_after_start`]): re-apply MCP to each sandbox (`apply` writes
/// its agent config again, which marks it for a restart).
pub fn reapply_moved(sandboxes: &[String], mut apply: impl FnMut(&str)) {
    for s in sandboxes {
        apply(s);
    }
}

/// `state` of entry `id` as the WebView shows it.
pub fn auth_status(id: &str, state: &AuthState) -> McpAuthStatus {
    let (state, expires_ms, error) = match state {
        AuthState::SignedOut => (McpAuthState::SignedOut, None, None),
        AuthState::SignedIn { expires_ms } => (McpAuthState::SignedIn, Some(*expires_ms), None),
        AuthState::Expired => (McpAuthState::Expired, None, None),
        AuthState::RefreshFailed(m) => (McpAuthState::RefreshFailed, None, Some(m.clone())),
        AuthState::Error(m) => (McpAuthState::Error, None, Some(m.clone())),
    };
    McpAuthStatus {
        id: id.to_string(),
        state,
        expires_ms,
        error,
    }
}

/// Create `dir` (and its parents) and make it the user's alone: mode 0700
/// (Unix), `restrict_to_user` (Windows).
#[cfg(unix)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Create `dir` (and its parents) and make it the user's alone: mode 0700
/// (Unix), `restrict_to_user` (Windows).
#[cfg(windows)]
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    crate::fsio::restrict(dir, true)
}

#[cfg(test)]
#[path = "mcp_broker_tests.rs"]
mod tests;
