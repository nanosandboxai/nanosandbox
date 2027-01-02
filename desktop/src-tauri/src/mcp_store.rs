//! The MCP store: MCP servers a sandbox either gets by default or picks.
//!
//! **Entries.** `settings.json` `mcp.entries` holds one [`McpEntry`] per
//! server: a stable random `id` (the generator of [`crate::entry_store`]), a
//! `name` unique in the store and checked by [`crate::validation::mcp_name`]
//! (it becomes a key in the agent's config), its `description`, where it
//! came from ([`McpSource`]), how it is reached ([`McpTransportSetting`]: a
//! local command the agent starts in the guest, or a remote URL), a
//! `default` switch and `changed_ms` (raised when anything the agent's
//! config gets from it, or the default, changes).
//!
//! **Secrets.** An env or header item ticked Secret keeps no value here:
//! its value lives in the app's encrypted store ([`crate::vault`], account
//! `mcp:<secret_id>`) and the item keeps only `secret_id`. Values are read
//! back ([`resolve`]) only when a sandbox's config is written, where they
//! sit in plain text in the agent's config file (mode 0600).
//!
//! **Sign-in.** [`McpAuth::OAuth`] marks a remote server the app signs in
//! to itself ([`crate::mcp_broker`]): its tokens live in the vault as
//! `mcp-oauth:<id>`, and the client secret of the user's own OAuth app, if
//! any, as `mcp:<client_secret_id>`. Only a remote (HTTP or SSE) server can
//! sign in.
//!
//! **Check.** A remote server's last check ([`McpCheck`]: `none`, `oauth`,
//! `key` or `unknown`) is saved on it ([`record_check`]), with
//! `sign_in_ignored` when the user ignores what it asks for
//! ([`set_ignored`]). An edit of the URL, the headers or the sign-in
//! clears both; neither is part of [`config_hash`].
//!
//! **Catalogs.** `mcp.catalogs` holds the user's own catalogs (registries
//! that serve the MCP registry API) and the built-in official registry's
//! switch, in the shape of [`crate::skill_store::CatalogSetting`].

use std::collections::{BTreeSet, HashMap};

use sandbox::{McpServerConfig, McpTransport};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ts_rs::TS;

use crate::entry_store::{random_id, valid_id, EntryPicks};
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::settings_store::{Settings, SettingsStore};
use crate::skill_store::CatalogSetting;

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

fn not_found(id: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("MCP server {id} no longer exists"),
    )
}

/// Where an MCP server came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpSource {
    /// Added from a catalog: `catalog` is the catalog's id (the built-in
    /// `"official"` or a custom one's, which may since have been removed),
    /// `server` the registry's name for it (`io.github.user/weather`) and
    /// `version` the version added.
    Catalog {
        catalog: String,
        server: String,
        #[serde(default)]
        version: Option<String>,
    },
    /// Created in the app (`from`: the catalog server it was edited from).
    Custom {
        #[serde(default)]
        from: Option<String>,
    },
    /// Imported from another tool's config file (`from`: its path).
    Imported { from: String },
}

impl Default for McpSource {
    fn default() -> Self {
        Self::Custom { from: None }
    }
}

/// One env variable (local) or header (remote) as stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpItem {
    pub key: String,
    /// The value of a non-secret item (`None` for a secret).
    pub value: Option<String>,
    /// A secret item's vault id (account `mcp:<id>`); `None`: not secret.
    pub secret_id: Option<String>,
    /// The server needs it (from its catalog): saving it empty is refused.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub required: bool,
    /// How the value is sent: `{}` stands for it (`Bearer {}`); `None`:
    /// as typed.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<String>,
    /// Fields this app does not know: kept and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

impl McpItem {
    pub fn secret(&self) -> bool {
        self.secret_id.is_some()
    }
}

/// How an MCP server is reached, as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpTransportSetting {
    /// A local command the agent starts inside the guest.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<McpItem>,
    },
    /// A remote server over Streamable HTTP.
    Http {
        url: String,
        #[serde(default)]
        headers: Vec<McpItem>,
    },
    /// A remote server over HTTP + Server-Sent Events (Codex, Goose and
    /// OpenCode can't use it).
    Sse {
        url: String,
        #[serde(default)]
        headers: Vec<McpItem>,
    },
}

impl Default for McpTransportSetting {
    fn default() -> Self {
        Self::Stdio {
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

impl McpTransportSetting {
    /// Its env (local) or headers (remote).
    pub fn items(&self) -> &[McpItem] {
        match self {
            Self::Stdio { env, .. } => env,
            Self::Http { headers, .. } | Self::Sse { headers, .. } => headers,
        }
    }

    /// The runtime's transport.
    pub fn kind(&self) -> McpTransport {
        match self {
            Self::Stdio { .. } => McpTransport::Stdio,
            Self::Http { .. } => McpTransport::Http,
            Self::Sse { .. } => McpTransport::Sse,
        }
    }
}

/// How the app signs in to a remote server, as stored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpAuth {
    /// No sign-in (headers, if any, carry the credentials).
    #[default]
    None,
    /// OAuth, signed in in the app ([`crate::mcp_broker`]). `client_id`:
    /// the user's own OAuth app (else the app registers itself, RFC 7591);
    /// its secret is in the vault as `mcp:<client_secret_id>`.
    OAuth {
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        client_secret_id: Option<String>,
        #[serde(default)]
        scopes: Vec<String>,
    },
}

impl McpAuth {
    pub fn is_oauth(&self) -> bool {
        matches!(self, Self::OAuth { .. })
    }

    fn client_secret_id(&self) -> Option<&str> {
        match self {
            Self::OAuth {
                client_secret_id, ..
            } => client_secret_id.as_deref(),
            Self::None => None,
        }
    }
}

/// How the app signs in, as the dialog sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpAuthInput {
    #[default]
    None,
    OAuth {
        /// The user's own OAuth app; `None`: the app registers itself.
        #[serde(default)]
        client_id: Option<String>,
        /// Its secret. `None` keeps the stored one (an edit that did not
        /// retype it).
        #[serde(default)]
        client_secret: Option<String>,
        #[serde(default)]
        scopes: Vec<String>,
    },
}

/// What the last check of a remote server found
/// ([`crate::mcp_catalog::classify`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpCheckResult {
    /// It answered `initialize`: nothing to do.
    None,
    /// It signs in with OAuth: connect it in the app.
    Oauth,
    /// It refused the request (401/403) with no OAuth signs: it needs a key
    /// or token in its headers.
    Key,
    /// It could not be told (timeout, network error, 5xx, anything else).
    #[default]
    Unknown,
}

/// A remote server's saved check (`McpEntry.check`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpCheck {
    pub result: McpCheckResult,
    #[ts(type = "number")]
    pub checked_ms: u64,
    /// For `unknown`: a short plain reason.
    pub detail: Option<String>,
}

/// An MCP server as `settings.json` stores it (never a secret value).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpEntry {
    /// 16 lowercase hex characters, never changed.
    pub id: String,
    /// Unique in the store; its key in the agent's config.
    pub name: String,
    pub description: String,
    pub source: McpSource,
    pub transport: McpTransportSetting,
    /// Every sandbox gets it unless it excludes it.
    pub default: bool,
    /// The projects whose new sandboxes get it ([`crate::project_gets`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub projects: Vec<String>,
    /// When what the agent gets from it, or the default, last changed.
    #[ts(type = "number")]
    pub changed_ms: u64,
    /// How the app signs in to it (absent in older files: none).
    #[ts(as = "Option<McpAuth>", optional)]
    pub auth: McpAuth,
    /// The last check ([`record_check`]); `None`: never checked. Cleared by
    /// an edit of the URL, the headers or the sign-in; never part of
    /// [`config_hash`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub check: Option<McpCheck>,
    /// The user chose to ignore what the check asks for ([`set_ignored`]).
    /// Cleared like `check`; never part of [`config_hash`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub sign_in_ignored: bool,
    /// Fields this app does not know: kept and written back unchanged.
    #[serde(flatten)]
    #[ts(skip)]
    pub extra: Map<String, Value>,
}

/// One env variable or header as the dialog sends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpItemInput {
    pub key: String,
    /// The value. For a secret, `None` keeps the stored value of the same
    /// key (an edit that did not retype it).
    pub value: Option<String>,
    pub secret: bool,
    /// The server needs it: an empty value is refused. An item that is not
    /// required and has no value is left out of the server (an optional
    /// API key not given).
    #[ts(as = "Option<bool>", optional)]
    pub required: bool,
    /// How the value is sent: `{}` stands for it (`Bearer {}`).
    #[ts(optional)]
    pub format: Option<String>,
}

/// How an MCP server is reached, as the dialog sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum McpTransportInput {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<McpItemInput>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: Vec<McpItemInput>,
    },
    Sse {
        url: String,
        #[serde(default)]
        headers: Vec<McpItemInput>,
    },
}

impl Default for McpTransportInput {
    fn default() -> Self {
        Self::Stdio {
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

impl McpTransportInput {
    fn items(&self) -> &[McpItemInput] {
        match self {
            Self::Stdio { env, .. } => env,
            Self::Http { headers, .. } | Self::Sse { headers, .. } => headers,
        }
    }
}

/// An MCP server as the UI sends it (New / Edit / Add from a catalog or an
/// import).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpInput {
    /// `None` adds a server; `Some` edits that one.
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub transport: McpTransportInput,
    pub default: bool,
    /// How the app signs in. Absent: a new server has none, an edit keeps
    /// the stored one (and its client secret).
    #[ts(optional)]
    pub auth: Option<McpAuthInput>,
}

/// The vault account of a secret item's value.
pub fn secret_account(secret_id: &str) -> String {
    format!("mcp:{secret_id}")
}

fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A new id no entry of any store, catalog or secret item has.
fn new_id(s: &Settings, also: &BTreeSet<String>) -> Result<String, ApiError> {
    random_id(&|id| {
        also.contains(id)
            || s.mcp.entries.iter().any(|e| {
                e.id == id
                    || e.auth.client_secret_id() == Some(id)
                    || e.transport
                        .items()
                        .iter()
                        .any(|i| i.secret_id.as_deref() == Some(id))
            })
            || s.mcp.catalogs.iter().any(|c| c.id == id)
            || s.skills.entries.iter().any(|e| e.id == id)
            || s.skills.catalogs.iter().any(|c| c.id == id)
            || s.env
                .entries
                .iter()
                .chain(&s.secrets.entries)
                .any(|e| e.id == id)
    })
}

fn entries_patch(list: &[McpEntry]) -> Value {
    serde_json::json!({ "mcp": { "entries": list } })
}

fn store_err(name: &str, e: String) -> ApiError {
    conflict(format!(
        "{name}: the secret store can't be used ({e}); nothing was saved"
    ))
}

/// The Name, URL, command and items of `input`, as the fields check them.
pub fn check_input(input: &McpInput) -> Result<(), ApiError> {
    use crate::validation::{env_key, field_error, mcp_header, mcp_name, mcp_url};
    field_error("Name", mcp_name(&input.name))?;
    match &input.transport {
        McpTransportInput::Stdio { command, args, env } => {
            if command.trim().is_empty() {
                return Err(conflict("Command: Fill in this field."));
            }
            if command.contains(['\n', '\0']) || args.iter().any(|a| a.contains('\0')) {
                return Err(conflict("Command: Use one line"));
            }
            for i in env {
                if i.key.is_empty() {
                    return Err(conflict("Variable: Fill in this field."));
                }
                field_error("Variable", env_key(&i.key))?;
            }
        }
        McpTransportInput::Http { url, headers } | McpTransportInput::Sse { url, headers } => {
            field_error("URL", mcp_url(url))?;
            for i in headers {
                field_error("Header", mcp_header(&i.key))?;
            }
        }
    }
    if let Some(McpAuthInput::OAuth {
        client_id,
        client_secret,
        scopes,
    }) = &input.auth
    {
        if matches!(input.transport, McpTransportInput::Stdio { .. }) {
            return Err(conflict(
                "Sign-in: OAuth needs a remote server (HTTP or SSE)",
            ));
        }
        let one_line = |v: &str| !v.chars().any(char::is_control);
        let cid = client_id.as_deref().unwrap_or("");
        if !one_line(cid) || cid.len() > 512 {
            return Err(conflict("Client ID: Use one line"));
        }
        if cid.trim().is_empty() && client_secret.as_deref().is_some_and(|s| !s.is_empty()) {
            return Err(conflict("Client secret: Fill in the Client ID first"));
        }
        if client_secret.as_deref().is_some_and(|s| !one_line(s)) {
            return Err(conflict("Client secret: Use one line"));
        }
        if scopes
            .iter()
            .any(|s| s.is_empty() || s.contains(char::is_whitespace) || !one_line(s))
        {
            return Err(conflict("Scopes: one word each"));
        }
    }
    let mut seen = BTreeSet::new();
    for i in input.transport.items() {
        if !seen.insert(i.key.to_ascii_lowercase()) {
            return Err(conflict(format!("{} is listed twice", i.key)));
        }
        if i.value.as_deref().is_some_and(|v| v.contains('\0')) {
            return Err(conflict(format!("{}: the value can't hold a NUL", i.key)));
        }
        if let Some(f) = &i.format {
            if f.matches("{}").count() != 1 || f.contains('\0') {
                return Err(conflict(format!(
                    "{}: its format must hold {{}} once, where the value goes",
                    i.key
                )));
            }
        }
    }
    Ok(())
}

// ── The store ─────────────────────────────────────────────────────────────

/// The servers, in the order they were added.
pub fn list(settings: &SettingsStore) -> Vec<McpEntry> {
    settings.get().mcp.entries
}

/// Add (`input.id == None`, from `source`) or edit an MCP server and return
/// it as saved. Secret values go to `store` first and are put back as they
/// were when `settings.json` can't be saved; a secret no longer used is
/// removed after the save.
///
/// Refused (`Conflict`): a field's message, a name the store already has,
/// a new secret with no value; an edit of an id the store does not have is
/// `NotFound`. An edit keeps the entry's source, except that a catalog
/// server becomes a custom one.
pub fn save(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    input: McpInput,
    source: Option<McpSource>,
) -> Result<McpEntry, ApiError> {
    check_input(&input)?;
    let current = settings.get();
    let old = match &input.id {
        Some(id) => Some(
            current
                .mcp
                .entries
                .iter()
                .find(|e| &e.id == id)
                .cloned()
                .ok_or_else(|| not_found(id))?,
        ),
        None => None,
    };
    if current
        .mcp
        .entries
        .iter()
        .any(|e| e.name == input.name && input.id.as_ref() != Some(&e.id))
    {
        return Err(conflict(format!("Name: {} exists", input.name)));
    }
    let old_secret = |key: &str| -> Option<String> {
        old.as_ref().and_then(|o| {
            o.transport
                .items()
                .iter()
                .find(|i| i.key == key)
                .and_then(|i| i.secret_id.clone())
        })
    };
    // The items as stored, and the vault writes they need.
    let mut fresh: BTreeSet<String> = BTreeSet::new();
    let mut writes: Vec<(String, String)> = Vec::new();
    // An item with no value: refused when required, else left out (an
    // optional API key or header not given). A secret with no value keeps
    // the stored one of the same key.
    let mut items_for = |list: &[McpItemInput]| -> Result<Vec<McpItem>, ApiError> {
        let mut out = Vec::new();
        for i in list {
            let typed = i.value.clone().filter(|v| !v.is_empty());
            let missing = || conflict(format!("Type a value for {}", i.key));
            if !i.secret {
                match typed {
                    Some(v) => out.push(McpItem {
                        key: i.key.clone(),
                        value: Some(v),
                        required: i.required,
                        format: i.format.clone(),
                        ..McpItem::default()
                    }),
                    None if i.required => return Err(missing()),
                    None => {}
                }
                continue;
            }
            let id = match (old_secret(&i.key), &typed) {
                (Some(id), None) => {
                    out.push(secret_item(i, id));
                    continue;
                }
                (None, None) if i.required => return Err(missing()),
                (None, None) => continue,
                (Some(id), Some(_)) => id,
                (None, Some(_)) => {
                    let id = new_id(&current, &fresh)?;
                    fresh.insert(id.clone());
                    id
                }
            };
            writes.push((id.clone(), typed.unwrap_or_default()));
            out.push(secret_item(i, id));
        }
        Ok(out)
    };
    let transport = match &input.transport {
        McpTransportInput::Stdio { command, args, env } => McpTransportSetting::Stdio {
            command: command.trim().to_string(),
            args: args.clone(),
            env: items_for(env)?,
        },
        McpTransportInput::Http { url, headers } => McpTransportSetting::Http {
            url: url.clone(),
            headers: items_for(headers)?,
        },
        McpTransportInput::Sse { url, headers } => McpTransportSetting::Sse {
            url: url.clone(),
            headers: items_for(headers)?,
        },
    };

    // The sign-in, and its client secret's vault write.
    let auth = match &input.auth {
        None => old.as_ref().map(|o| o.auth.clone()).unwrap_or_default(),
        Some(McpAuthInput::None) => McpAuth::None,
        Some(McpAuthInput::OAuth {
            client_id,
            client_secret,
            scopes,
        }) => {
            let client_id = client_id
                .as_deref()
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string);
            let typed = client_secret.clone().filter(|v| !v.is_empty());
            let old_sid = old
                .as_ref()
                .and_then(|o| o.auth.client_secret_id())
                .map(str::to_string);
            let client_secret_id = match (&client_id, old_sid, typed) {
                (None, _, _) => None,
                (Some(_), old_sid, None) => old_sid,
                (Some(_), Some(sid), Some(v)) => {
                    writes.push((sid.clone(), v));
                    Some(sid)
                }
                (Some(_), None, Some(v)) => {
                    let sid = new_id(&current, &fresh)?;
                    fresh.insert(sid.clone());
                    writes.push((sid.clone(), v));
                    Some(sid)
                }
            };
            McpAuth::OAuth {
                client_id,
                client_secret_id,
                scopes: scopes.clone(),
            }
        }
    };
    if auth.is_oauth() && matches!(transport, McpTransportSetting::Stdio { .. }) {
        return Err(conflict(
            "Sign-in: OAuth needs a remote server (HTTP or SSE)",
        ));
    }

    // Vault first, remembering what each account held.
    let mut undo: Vec<(String, Option<String>)> = Vec::new();
    let mut secret_changed = false;
    let put_back = |undo: &[(String, Option<String>)]| {
        for (account, before) in undo {
            let _ = match before {
                Some(v) => store.set(account, v),
                None => store.remove(account).map(|_| ()),
            };
        }
    };
    for (id, value) in &writes {
        let account = secret_account(id);
        let before = match store.get(&account) {
            Ok(b) => b,
            Err(e) => {
                put_back(&undo);
                return Err(store_err(&input.name, e));
            }
        };
        if before.as_deref() == Some(value.as_str()) {
            continue;
        }
        secret_changed = true;
        if let Err(e) = store.set(&account, value) {
            put_back(&undo);
            return Err(store_err(&input.name, e));
        }
        undo.push((account, before));
    }

    let mut saved: Option<McpEntry> = None;
    let result = settings.update_with(|cur| {
        let mut list = cur.mcp.entries.clone();
        if list
            .iter()
            .any(|e| e.name == input.name && input.id.as_ref() != Some(&e.id))
        {
            return Err(conflict(format!("Name: {} exists", input.name)));
        }
        let now = epoch_ms();
        let next = match &input.id {
            Some(id) => {
                let i = list
                    .iter()
                    .position(|e| &e.id == id)
                    .ok_or_else(|| not_found(id))?;
                let old = list[i].clone();
                let changed = secret_changed
                    || old.auth != auth
                    || old.transport != transport
                    || old.name != input.name
                    || old.default != input.default;
                // A new URL, headers (a retyped value too) or sign-in makes
                // the saved check stale.
                let retarget = secret_changed || old.auth != auth || old.transport != transport;
                let next = McpEntry {
                    name: input.name.clone(),
                    description: input.description.clone(),
                    source: match (source.clone(), old.source.clone()) {
                        (Some(s), _) => s,
                        (None, McpSource::Catalog { server, .. }) => {
                            McpSource::Custom { from: Some(server) }
                        }
                        (None, other) => other,
                    },
                    transport: transport.clone(),
                    default: input.default,
                    auth: auth.clone(),
                    changed_ms: if changed {
                        now.max(old.changed_ms + 1)
                    } else {
                        old.changed_ms
                    },
                    check: if retarget { None } else { old.check.clone() },
                    sign_in_ignored: !retarget && old.sign_in_ignored,
                    ..old
                };
                list[i] = next.clone();
                next
            }
            None => {
                let next = McpEntry {
                    id: new_id(cur, &fresh)?,
                    name: input.name.clone(),
                    description: input.description.clone(),
                    source: source.clone().unwrap_or_default(),
                    transport: transport.clone(),
                    default: input.default,
                    projects: Vec::new(),
                    changed_ms: now,
                    auth: auth.clone(),
                    check: None,
                    sign_in_ignored: false,
                    extra: Map::new(),
                };
                list.push(next.clone());
                next
            }
        };
        saved = Some(next);
        Ok(entries_patch(&list))
    });
    match result {
        Ok(_) => {
            let saved = saved.ok_or_else(|| ApiError::internal("the server was not saved"))?;
            // Secrets the edit dropped.
            if let Some(old) = &old {
                for i in old.transport.items() {
                    if let Some(id) = &i.secret_id {
                        if !saved
                            .transport
                            .items()
                            .iter()
                            .any(|n| n.secret_id.as_ref() == Some(id))
                        {
                            let _ = store.remove(&secret_account(id));
                        }
                    }
                }
                if let Some(sid) = old.auth.client_secret_id() {
                    if saved.auth.client_secret_id() != Some(sid) {
                        let _ = store.remove(&secret_account(sid));
                    }
                }
            }
            Ok(saved)
        }
        Err(e) => {
            put_back(&undo);
            Err(e)
        }
    }
}

fn secret_item(i: &McpItemInput, id: String) -> McpItem {
    McpItem {
        key: i.key.clone(),
        value: None,
        secret_id: Some(id),
        required: i.required,
        format: i.format.clone(),
        extra: Map::new(),
    }
}

/// Delete servers `ids` (every id must exist, else `NotFound` and nothing
/// changes): `settings.json` first, then their secret values.
pub fn delete(
    settings: &SettingsStore,
    store: &dyn SecretStore,
    ids: &[String],
) -> Result<Vec<McpEntry>, ApiError> {
    let mut gone: Vec<McpEntry> = Vec::new();
    settings.update_with(|cur| {
        let list = &cur.mcp.entries;
        if let Some(id) = ids.iter().find(|id| !list.iter().any(|e| &e.id == *id)) {
            return Err(not_found(id));
        }
        let (out, keep): (Vec<McpEntry>, Vec<McpEntry>) =
            list.iter().cloned().partition(|e| ids.contains(&e.id));
        gone = out;
        Ok(entries_patch(&keep))
    })?;
    let failed: Vec<String> = gone
        .iter()
        .flat_map(|e| {
            e.transport
                .items()
                .iter()
                .filter_map(|i| i.secret_id.as_deref())
                .chain(e.auth.client_secret_id())
                .filter_map(|id| {
                    store
                        .remove(&secret_account(id))
                        .err()
                        .map(|err| format!("{} ({err})", e.name))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    if !failed.is_empty() {
        return Err(conflict(format!(
            "deleted, but these stored values were not: {}",
            failed.join(", ")
        )));
    }
    Ok(gone)
}

/// Turn server `id`'s default on or off and return it as saved.
pub fn set_default(settings: &SettingsStore, id: &str, on: bool) -> Result<McpEntry, ApiError> {
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.mcp.entries.clone();
        let e = list
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| not_found(id))?;
        if e.default != on {
            e.default = on;
            e.changed_ms = epoch_ms().max(e.changed_ms + 1);
        }
        saved = Some(e.clone());
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the server was not saved"))
}

/// Save `check` on server `id`, probed as `probed` was stored. An OAuth
/// result on a server with no sign-in, no secret header and no
/// `Authorization` header switches it to
/// OAuth (the app registers itself): a change of what the agent gets, so
/// `changed_ms` rises and sandboxes that applied it show it as pending.
/// Nothing else a check saves is such a change. When the server's URL,
/// headers or sign-in changed while it was probed, the check is stale and
/// nothing is saved (also after any edit that raised `changed_ms`, such
/// as a retyped secret): the server is returned as it is.
pub fn record_check(
    settings: &SettingsStore,
    id: &str,
    probed: &McpEntry,
    check: McpCheck,
) -> Result<McpEntry, ApiError> {
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.mcp.entries.clone();
        let e = list
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| not_found(id))?;
        // A retyped secret keeps its id: `changed_ms` tells that edit too.
        if e.transport != probed.transport
            || e.auth != probed.auth
            || e.changed_ms != probed.changed_ms
        {
            saved = Some(e.clone());
            return Ok(entries_patch(&list));
        }
        if check.result == McpCheckResult::Oauth
            && e.auth == McpAuth::None
            && !has_secret(e)
            && !e
                .transport
                .items()
                .iter()
                .any(|i| i.key.eq_ignore_ascii_case("authorization"))
            && !matches!(e.transport, McpTransportSetting::Stdio { .. })
        {
            e.auth = McpAuth::OAuth {
                client_id: None,
                client_secret_id: None,
                scopes: vec![],
            };
            e.changed_ms = epoch_ms().max(e.changed_ms + 1);
        }
        e.check = Some(check.clone());
        saved = Some(e.clone());
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the server was not saved"))
}

/// Ignore (or stop ignoring) what server `id`'s check asks for, and return
/// it as saved. Not a change a sandbox applies.
pub fn set_ignored(
    settings: &SettingsStore,
    id: &str,
    ignored: bool,
) -> Result<McpEntry, ApiError> {
    let mut saved = None;
    settings.update_with(|cur| {
        let mut list = cur.mcp.entries.clone();
        let e = list
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or_else(|| not_found(id))?;
        e.sign_in_ignored = ignored;
        saved = Some(e.clone());
        Ok(entries_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the server was not saved"))
}

/// The servers a sandbox with `picks` uses, in store order: every default
/// it does not exclude, plus every server it picks.
pub fn effective<'a>(entries: &'a [McpEntry], picks: &EntryPicks) -> Vec<&'a McpEntry> {
    entries
        .iter()
        .filter(|e| picks.picked.contains(&e.id) || (e.default && !picks.excluded.contains(&e.id)))
        .collect()
}

/// What a sandbox's agent config gets from `entry` (lowercase hex sha256 of
/// its name, transport and `changed_ms`, plus its sign-in when it signs in
/// through the app): a change shows as not applied. An entry with no
/// sign-in hashes as it did before sign-in existed; `check` and
/// `sign_in_ignored` are never part of it.
pub fn config_hash(entry: &McpEntry) -> String {
    let mut doc = serde_json::json!({
        "name": entry.name,
        "transport": entry.transport,
        "changed_ms": entry.changed_ms,
    });
    if entry.auth.is_oauth() {
        doc["auth"] = serde_json::json!(entry.auth);
    }
    crate::skill_store::sha256_hex(doc.to_string().as_bytes())
}

/// Where a sandbox reaches a server that signs in through the app: its
/// route through the app's proxy ([`crate::mcp_broker::guest_url`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerRoute {
    pub url: String,
}

/// `entry` as the runtime writes it into an agent's config, secret values
/// read from `store` (an error names the server and key). A server that
/// signs in through the app ([`McpAuth::OAuth`]) gets `via`'s URL and no
/// headers (the proxy adds them and the bearer); without `via` it is
/// refused.
pub fn resolve(
    entry: &McpEntry,
    store: &dyn SecretStore,
    via: Option<&BrokerRoute>,
) -> Result<McpServerConfig, String> {
    let values = |items: &[McpItem]| -> Result<HashMap<String, String>, String> {
        items
            .iter()
            .map(|i| {
                let v = match &i.secret_id {
                    None => i.value.clone().unwrap_or_default(),
                    Some(id) => store
                        .get(&secret_account(id))
                        .map_err(|e| {
                            format!(
                                "MCP server {}: the secret store can't be read ({e})",
                                entry.name
                            )
                        })?
                        .ok_or_else(|| {
                            format!(
                                "MCP server {}: the value of {} is not in the secret store. Edit the server and type it again.",
                                entry.name, i.key
                            )
                        })?,
                };
                let v = match &i.format {
                    Some(f) => f.replacen("{}", &v, 1),
                    None => v,
                };
                Ok((i.key.clone(), v))
            })
            .collect()
    };
    Ok(match &entry.transport {
        McpTransportSetting::Stdio { command, args, env } => McpServerConfig {
            transport: McpTransport::Stdio,
            command: command.clone(),
            args: args.clone(),
            env: values(env)?,
            ..McpServerConfig::default()
        },
        McpTransportSetting::Http { .. } | McpTransportSetting::Sse { .. }
            if entry.auth.is_oauth() =>
        {
            let via = via.ok_or_else(|| {
                format!(
                    "MCP server {} signs in through the app, but the app's MCP sign-in proxy isn't running. Restart the app.",
                    entry.name
                )
            })?;
            McpServerConfig {
                transport: entry.transport.kind(),
                url: Some(via.url.clone()),
                ..McpServerConfig::default()
            }
        }
        McpTransportSetting::Http { url, headers } | McpTransportSetting::Sse { url, headers } => {
            McpServerConfig {
                transport: entry.transport.kind(),
                url: Some(url.clone()),
                headers: values(headers)?,
                ..McpServerConfig::default()
            }
        }
    })
}

/// Whether `entry` carries a vault value.
pub fn has_secret(entry: &McpEntry) -> bool {
    entry.transport.items().iter().any(McpItem::secret)
}

// ── Catalogs ──────────────────────────────────────────────────────────────

/// The built-in catalog's id.
pub const OFFICIAL_CATALOG: &str = "official";

/// The built-in catalogs: id, name, URL (a registry serving the MCP
/// registry API at `<url>/v0.1/servers`).
pub const BUILTIN_CATALOGS: [(&str, &str, &str); 1] = [(
    OFFICIAL_CATALOG,
    "Official MCP registry",
    "https://registry.modelcontextprotocol.io",
)];

/// `NANOSB_MCP_REGISTRY_URL` replaces the official registry's URL (tests,
/// a mirror).
pub fn builtin_url(id: &str) -> Option<String> {
    let (_, _, url) = BUILTIN_CATALOGS.iter().find(|(b, _, _)| *b == id)?;
    if id == OFFICIAL_CATALOG {
        if let Ok(u) = std::env::var("NANOSB_MCP_REGISTRY_URL") {
            if !u.is_empty() {
                return Some(u);
            }
        }
    }
    Some(url.to_string())
}

pub fn is_builtin_catalog(id: &str) -> bool {
    BUILTIN_CATALOGS.iter().any(|(b, _, _)| *b == id)
}

fn catalogs_patch(list: &[CatalogSetting]) -> Value {
    serde_json::json!({ "mcp": { "catalogs": list } })
}

fn catalog_not_found(id: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("catalog {id} no longer exists"),
    )
}

pub fn catalog_settings(settings: &SettingsStore) -> Vec<CatalogSetting> {
    settings.get().mcp.catalogs
}

/// Whether catalog `id` is switched on (`None`: no such catalog).
pub fn catalog_enabled(stored: &[CatalogSetting], id: &str) -> Option<bool> {
    match stored.iter().find(|c| c.id == id) {
        Some(c) => Some(c.enabled),
        None => is_builtin_catalog(id).then_some(true),
    }
}

/// Built-in catalog `id` was removed by the user.
pub fn catalog_removed(stored: &[CatalogSetting], id: &str) -> bool {
    stored.iter().any(|c| c.id == id && c.builtin && c.removed)
}

/// List removed built-in `id` again, switched on.
pub fn restore_builtin(settings: &SettingsStore, id: &str) -> Result<(), ApiError> {
    settings.update_with(|cur| {
        let list: Vec<CatalogSetting> = cur
            .mcp
            .catalogs
            .iter()
            .filter(|c| c.id != id)
            .cloned()
            .collect();
        Ok(catalogs_patch(&list))
    })?;
    Ok(())
}

fn check_catalog_name(cur: &Settings, name: &str, except: Option<&str>) -> Result<(), ApiError> {
    crate::validation::field_error("Name", crate::validation::catalog_name(name))?;
    let taken = BUILTIN_CATALOGS
        .iter()
        .filter(|(id, _, _)| !catalog_removed(&cur.mcp.catalogs, id))
        .map(|(_, n, _)| n.to_string())
        .chain(
            cur.mcp
                .catalogs
                .iter()
                .filter(|c| !c.builtin && Some(c.id.as_str()) != except)
                .map(|c| c.name.clone()),
        )
        .any(|n| n.to_lowercase() == name.to_lowercase());
    if taken {
        return Err(conflict(format!("Name: A catalog named {name} exists")));
    }
    Ok(())
}

/// Check a custom catalog before it is fetched: its name and URL.
pub fn check_catalog(
    settings: &SettingsStore,
    id: Option<&str>,
    name: &str,
    url: &str,
) -> Result<(), ApiError> {
    let cur = settings.get();
    if let Some(id) = id {
        if is_builtin_catalog(id) {
            return Err(conflict("A built-in catalog can't be changed"));
        }
        if !cur.mcp.catalogs.iter().any(|c| c.id == id && !c.builtin) {
            return Err(catalog_not_found(id));
        }
    }
    check_catalog_name(&cur, name, id)?;
    crate::validation::field_error("URL", crate::validation::catalog_url(url))
}

/// Add (`id == None`) or edit a custom catalog and return it as saved.
pub fn put_catalog(
    settings: &SettingsStore,
    id: Option<&str>,
    name: &str,
    url: &str,
) -> Result<CatalogSetting, ApiError> {
    check_catalog(settings, id, name, url)?;
    let mut saved = None;
    settings.update_with(|cur| {
        check_catalog_name(cur, name, id)?;
        let mut list = cur.mcp.catalogs.clone();
        let row = match id {
            Some(id) => {
                let row = list
                    .iter_mut()
                    .find(|c| c.id == id && !c.builtin)
                    .ok_or_else(|| catalog_not_found(id))?;
                row.name = name.to_string();
                row.url = url.to_string();
                row.clone()
            }
            None => {
                let row = CatalogSetting {
                    id: new_id(cur, &BTreeSet::new())?,
                    name: name.to_string(),
                    url: url.to_string(),
                    ..CatalogSetting::default()
                };
                list.push(row.clone());
                row
            }
        };
        saved = Some(row);
        Ok(catalogs_patch(&list))
    })?;
    saved.ok_or_else(|| ApiError::internal("the catalog was not saved"))
}

/// Switch catalog `id` (built-in or custom) on or off.
pub fn set_catalog_enabled(settings: &SettingsStore, id: &str, on: bool) -> Result<(), ApiError> {
    settings.update_with(|cur| {
        let mut list = cur.mcp.catalogs.clone();
        match list.iter_mut().find(|c| c.id == id) {
            Some(row) => row.enabled = on,
            None if is_builtin_catalog(id) => list.push(CatalogSetting {
                id: id.to_string(),
                enabled: on,
                builtin: true,
                ..CatalogSetting::default()
            }),
            None => return Err(catalog_not_found(id)),
        }
        Ok(catalogs_patch(&list))
    })?;
    Ok(())
}

/// Remove catalog `id` (its servers stay). A built-in is kept as a
/// `removed` mark: adding a catalog with its URL lists it again.
pub fn delete_catalog(settings: &SettingsStore, id: &str) -> Result<(), ApiError> {
    settings.update_with(|cur| {
        let mut list: Vec<CatalogSetting> = cur.mcp.catalogs.clone();
        if is_builtin_catalog(id) {
            list.retain(|c| c.id != id);
            list.push(CatalogSetting {
                id: id.to_string(),
                enabled: false,
                builtin: true,
                removed: true,
                ..CatalogSetting::default()
            });
        } else {
            if !list.iter().any(|c| c.id == id) {
                return Err(catalog_not_found(id));
            }
            list.retain(|c| c.id != id);
        }
        Ok(catalogs_patch(&list))
    })?;
    Ok(())
}

// ── Loading ───────────────────────────────────────────────────────────────

/// Drop entries a hand-edited or damaged `settings.json` holds: one message
/// each. Dropped: a bad id or name, an id or a name seen before, a secret
/// item whose id is not an id.
pub fn sanitize(entries: &mut Vec<McpEntry>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let mut names: BTreeSet<String> = BTreeSet::new();
    entries.retain(|e| {
        let problem = if !valid_id(&e.id) {
            Some(format!("'{}' has no valid id", e.name))
        } else if let Err(why) = crate::validation::mcp_name(&e.name) {
            Some(format!("'{}': Name: {why}", e.name))
        } else if ids.contains(&e.id) {
            Some(format!("the id of {} is listed twice", e.name))
        } else if names.contains(&e.name) {
            Some(format!("{} is listed twice", e.name))
        } else if e
            .transport
            .items()
            .iter()
            .any(|i| i.secret_id.as_deref().is_some_and(|s| !valid_id(s)))
        {
            Some(format!("{} has a secret with no valid id", e.name))
        } else if e.auth.is_oauth() && matches!(e.transport, McpTransportSetting::Stdio { .. }) {
            Some(format!("{}: OAuth needs a remote server", e.name))
        } else if e.auth.client_secret_id().is_some_and(|s| !valid_id(s)) {
            Some(format!("{} has a client secret with no valid id", e.name))
        } else {
            None
        };
        if let Some(why) = problem {
            out.push(format!("mcp.entries: {why}; the entry is ignored"));
            return false;
        }
        ids.insert(e.id.clone());
        names.insert(e.name.clone());
        true
    });
    out
}

/// Drop `mcp.catalogs` rows a hand-edited or damaged `settings.json` holds.
pub fn sanitize_catalogs(rows: &mut Vec<CatalogSetting>) -> Vec<String> {
    let mut out = Vec::new();
    let mut ids: BTreeSet<String> = BTreeSet::new();
    let removed: Vec<String> = rows
        .iter()
        .filter(|c| c.builtin && c.removed)
        .map(|c| c.id.clone())
        .collect();
    let mut names: BTreeSet<String> = BUILTIN_CATALOGS
        .iter()
        .filter(|(id, _, _)| !removed.iter().any(|r| r == id))
        .map(|(_, n, _)| n.to_lowercase())
        .collect();
    rows.retain(|c| {
        let problem = if c.builtin {
            (!is_builtin_catalog(&c.id)).then(|| format!("'{}' is not a built-in catalog", c.id))
        } else if !valid_id(&c.id) {
            Some(format!("'{}' has no valid id", c.name))
        } else if let Err(why) = crate::validation::catalog_name(&c.name) {
            Some(format!("'{}': Name: {why}", c.name))
        } else if let Err(why) = crate::validation::catalog_url(&c.url) {
            Some(format!("{}: URL: {why}", c.name))
        } else if names.contains(&c.name.to_lowercase()) {
            Some(format!("{} is listed twice", c.name))
        } else {
            None
        };
        let problem = problem.or_else(|| {
            ids.contains(&c.id)
                .then(|| format!("the id of {} is listed twice", c.id))
        });
        if let Some(why) = problem {
            out.push(format!("mcp.catalogs: {why}; the entry is ignored"));
            return false;
        }
        ids.insert(c.id.clone());
        if !c.builtin {
            names.insert(c.name.to_lowercase());
        }
        true
    });
    out
}

#[cfg(test)]
#[path = "mcp_store_tests.rs"]
mod tests;
