//! A sandbox's MCP servers: which store servers it picks, and which of them
//! the app wrote into its agent's config.
//!
//! **File.** `$NANOSB_HOME/desktop/sandbox-mcp/<sandbox>.json`
//! ([`SandboxMcp`], version 1, temp file + rename) for every sandbox
//! created or imported in the app. A TUI or CLI sandbox has none.
//!
//! **Create.** [`prepare_create`] resolves the request's picks plus the
//! store's defaults ([`mcp_store::effective`]) to runtime
//! [`McpServerConfig`]s (secret values read from the vault) and adds them
//! to the agent config the deploy plan uses
//! (`nanosb_host::agent::resolved_or_default`, next to the skills): the
//! plan writes the agent's MCP file as before. [`record_created`] then
//! saves the record and makes that file owner-only (0600) when a vault
//! value was written into it.
//!
//! **Apply.** [`apply`] changes a sandbox's MCP servers while it runs or is
//! stopped, without rewriting the agent's file: the file in `state/`
//! (Claude's `.claude/.claude.json` also holds the agent's own state) is
//! read, and only the store's servers inside its MCP section are changed —
//! `mcpServers` (Claude, Cursor, Gemini), `mcp` (OpenCode, Crush),
//! `[mcp_servers.<name>]` (Codex, formatting kept) or `extensions` (Goose).
//! A server the app did not write (from `sandbox.yml`, or one the agent or
//! user added) is never changed or removed; a store server whose name one
//! of them already has is refused unless it is the same. The file is
//! written through a temp file and a rename, mode 0600, with the same path
//! guards as skills ([`crate::sandbox_skills::inside`], no links).
//!
//! **Sign-in.** A server that signs in through the app
//! ([`mcp_store::McpAuth::OAuth`]) is written with the sandbox's own route
//! through the app's proxy ([`crate::mcp_broker::guest_url`]) and no
//! headers: the proxy adds them and a fresh bearer. Without a running
//! proxy it is refused. After Apply, a create or a recreate (done,
//! refused or failed) the sandbox keeps routes only to the servers its
//! agent's file names ([`routed`], [`prune_routes`]); [`forget`] revokes
//! all of them.
//!
//! **sandbox.yml.** Servers an imported `sandbox.yml` sets are kept in the
//! record (`yml`) and shown read-only; a store server of the same name is
//! refused.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use sandbox::deploy::{ConfigGenerator, McpConfigFormat};
use sandbox::{AgentType, McpServerConfig, McpTransport};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::entry_store::EntryPicks;
use crate::error::{ApiError, ApiErrorCode};
use crate::keys::SecretStore;
use crate::mcp_broker::Broker;
use crate::mcp_store::{self, McpEntry};

/// The folder under `$NANOSB_HOME/desktop` holding one file per sandbox.
pub const SANDBOX_MCP_DIR: &str = "sandbox-mcp";

/// The file version [`save`] writes.
pub const SANDBOX_MCP_VERSION: u32 = 1;

/// A server a sandbox's `sandbox.yml` sets (read-only in the app).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(default)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct YmlServer {
    pub name: String,
    /// The command line or URL.
    pub summary: String,
    /// `true`: a remote server.
    pub remote: bool,
    pub enabled: bool,
}

impl YmlServer {
    pub fn of(name: &str, cfg: &McpServerConfig) -> Self {
        Self {
            name: name.to_string(),
            summary: cfg.summary(),
            remote: cfg.transport.is_remote(),
            enabled: cfg.enabled,
        }
    }
}

/// One sandbox's MCP file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxMcp {
    pub version: u32,
    /// Servers it picks and defaults it excludes (store ids).
    pub picks: EntryPicks,
    /// The store servers' names the app wrote into the agent's config.
    pub written: Vec<String>,
    /// The config file they are in, relative to `<sandbox>/state`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// [`mcp_store::config_hash`] of each server when it was written.
    pub applied_hashes: BTreeMap<String, String>,
    /// Applied while it ran and it has not restarted since.
    pub restart_pending: bool,
    pub applied_ms: u64,
    /// The agent type its config is made for (saved at create and import).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<AgentType>,
    /// Servers its `sandbox.yml` sets (an imported sandbox).
    pub yml: Vec<YmlServer>,
}

impl Default for SandboxMcp {
    fn default() -> Self {
        Self {
            version: SANDBOX_MCP_VERSION,
            picks: EntryPicks::default(),
            written: Vec::new(),
            file: None,
            applied_hashes: BTreeMap::new(),
            restart_pending: false,
            applied_ms: 0,
            agent_type: None,
            yml: Vec::new(),
        }
    }
}

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

static LOCK: Mutex<()> = Mutex::new(());

fn guard() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// `$NANOSB_HOME/desktop/sandbox-mcp`.
pub fn dir(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join(SANDBOX_MCP_DIR)
}

/// `<dir>/<sandbox>.json`; a name that is not a plain file name is refused.
pub fn path(home: &Path, sandbox: &str) -> Result<PathBuf, ApiError> {
    let plain = !sandbox.is_empty()
        && !sandbox.starts_with('.')
        && !sandbox.contains(['/', '\\', '\0', ':']);
    if !plain {
        return Err(conflict(format!("'{sandbox}' is not a sandbox name")));
    }
    Ok(dir(home).join(format!("{sandbox}.json")))
}

/// `sandbox`'s file (`None`: it has none); a damaged file is an error.
pub fn load(home: &Path, sandbox: &str) -> Result<Option<SandboxMcp>, ApiError> {
    let file = path(home, sandbox)?;
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(conflict(format!("could not read {}: {e}", file.display()))),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| {
        conflict(format!(
            "{} can't be read: {e}. Delete it, then pick the sandbox's MCP servers again and Apply them.",
            file.display()
        ))
    })
}

/// Write `sandbox`'s file (temp file + rename) as version 1.
pub fn save(home: &Path, sandbox: &str, record: &SandboxMcp) -> Result<(), ApiError> {
    let file = path(home, sandbox)?;
    let mut record = record.clone();
    record.version = SANDBOX_MCP_VERSION;
    let text = serde_json::to_string_pretty(&record).map_err(|e| {
        ApiError::internal(format!("could not encode {sandbox}'s MCP servers: {e}"))
    })?;
    crate::sandbox_skills::write_atomic(&file, text.as_bytes())
        .map_err(|e| ApiError::internal(format!("could not save {}: {e}", file.display())))
}

/// Delete `sandbox`'s file (the sandbox is gone); none is fine. Its routes
/// through the app's sign-in proxy are revoked too; without a running
/// `broker` they stay in its routes file, leading only to a sandbox that is
/// gone.
pub fn forget(home: &Path, sandbox: &str, broker: Option<&Broker>) -> Result<(), ApiError> {
    let file = path(home, sandbox)?;
    let _g = guard();
    let removed = match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ApiError::internal(format!(
            "could not delete {}: {e}",
            file.display()
        ))),
    };
    if let Some(b) = broker {
        b.routes.revoke_sandbox(sandbox)?;
    }
    removed
}

/// The sandboxes with a file, by name.
pub fn sandboxes(home: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir(home)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            path.extension()
                .filter(|e| *e == "json")
                .and(path.file_stem())
                .and_then(|s| s.to_str())
                .filter(|s| !s.starts_with('.'))
                .map(str::to_string)
        })
        .collect();
    out.sort();
    out
}

// ── The agent's MCP section ───────────────────────────────────────────────

/// Where an agent keeps its MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    /// A JSON object under this top-level key.
    Json(&'static str),
    /// Codex: `[mcp_servers.<name>]` tables in `config.toml`.
    Toml,
    /// Goose: `extensions` in `config.yaml`.
    Yaml,
}

fn section(agent: AgentType) -> Option<Section> {
    match McpConfigFormat::from(agent) {
        McpConfigFormat::Claude | McpConfigFormat::Cursor | McpConfigFormat::Gemini => {
            Some(Section::Json("mcpServers"))
        }
        McpConfigFormat::Opencode | McpConfigFormat::Crush => Some(Section::Json("mcp")),
        McpConfigFormat::Codex => Some(Section::Toml),
        McpConfigFormat::Goose => Some(Section::Yaml),
        _ => None,
    }
}

/// Whether `agent` reads MCP servers at all.
pub fn supported(agent: AgentType) -> bool {
    McpConfigFormat::from(agent).has_mcp()
}

/// Whether `agent` can reach a server over `transport` (Codex, Goose and
/// OpenCode skip `sse`).
pub fn agent_supports(agent: AgentType, transport: McpTransport) -> bool {
    McpConfigFormat::from(agent).supports(transport)
}

/// The agent's MCP file, relative to `state/` (`.claude/.claude.json`).
fn mcp_file(agent: AgentType) -> Option<String> {
    let probe = HashMap::from([(
        "x".to_string(),
        McpServerConfig {
            command: "x".into(),
            ..McpServerConfig::default()
        },
    )]);
    ConfigGenerator::generate_all(&probe, &agent)
        .into_iter()
        .find_map(|f| sandbox::deploy::merged_config_path(&f.relative_path))
}

/// The generated MCP file for `servers`, as bytes (`None`: none).
fn generated(agent: AgentType, servers: &HashMap<String, McpServerConfig>) -> Option<Vec<u8>> {
    ConfigGenerator::generate_all(servers, &agent)
        .into_iter()
        .next()
        .map(|f| f.content)
}

/// A name the app may not write: the agent's file already has a server of
/// that name the app did not add, with other settings.
fn taken(rel: &str, name: &str) -> ApiError {
    conflict(format!(
        "MCP server {name}: {rel} in the sandbox already has a server named {name} that the app did not add. Rename the store server or remove that one, then try again."
    ))
}

fn unreadable(rel: &str, what: &str, e: impl std::fmt::Display) -> ApiError {
    conflict(format!(
        "{rel} in the sandbox can't be read as {what} ({e}), so the app does not change it. Fix or remove it, or recreate the sandbox."
    ))
}

/// Merge `fresh` (the generated file for the store servers) into `current`
/// (the agent's file, if any): every name in `previous` (what the app wrote
/// before) is removed, then every server of `fresh` is set. Nothing else
/// in the file changes.
fn merge(
    sec: Section,
    rel: &str,
    current: Option<&[u8]>,
    fresh: &[u8],
    previous: &[String],
) -> Result<Vec<u8>, ApiError> {
    // Some generators write no file at all without servers (Cursor,
    // Gemini, OpenCode, Crush): that is an empty section, so every server
    // the app wrote is removed.
    let fresh: &[u8] = match (fresh.is_empty(), sec) {
        (true, Section::Json(_) | Section::Yaml) => b"{}",
        _ => fresh,
    };
    match sec {
        Section::Json(key) => merge_json(key, rel, current, fresh, previous),
        Section::Toml => merge_toml(rel, current, fresh, previous),
        Section::Yaml => merge_yaml(rel, current, fresh, previous),
    }
}

fn merge_json(
    key: &str,
    rel: &str,
    current: Option<&[u8]>,
    fresh: &[u8],
    previous: &[String],
) -> Result<Vec<u8>, ApiError> {
    use serde_json::Value;
    let fresh: Value =
        serde_json::from_slice(fresh).map_err(|e| ApiError::internal(e.to_string()))?;
    let servers = fresh
        .get(key)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    // No file yet: the generated one (its other keys included).
    let mut doc = match current {
        Some(bytes) if !bytes.iter().all(u8::is_ascii_whitespace) => {
            serde_json::from_slice::<Value>(bytes).map_err(|e| unreadable(rel, "JSON", e))?
        }
        _ => fresh.clone(),
    };
    let obj = doc
        .as_object_mut()
        .ok_or_else(|| unreadable(rel, "a JSON object", "another JSON value"))?;
    let had_key = obj.contains_key(key);
    let section = obj
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Default::default()));
    let map = section
        .as_object_mut()
        .ok_or_else(|| unreadable(rel, "JSON", format!("{key} is not an object")))?;
    for (name, value) in &servers {
        if !previous.contains(name) && map.get(name).is_some_and(|v| v != value) {
            return Err(taken(rel, name));
        }
    }
    for name in previous {
        map.remove(name);
    }
    for (name, value) in servers {
        map.insert(name, value);
    }
    if map.is_empty() && !had_key {
        obj.remove(key);
    }
    let mut out = serde_json::to_vec_pretty(&doc).map_err(|e| ApiError::internal(e.to_string()))?;
    out.push(b'\n');
    Ok(out)
}

fn merge_toml(
    rel: &str,
    current: Option<&[u8]>,
    fresh: &[u8],
    previous: &[String],
) -> Result<Vec<u8>, ApiError> {
    use toml_edit::{DocumentMut, Item, Table};
    let parse = |b: &[u8]| -> Result<DocumentMut, String> {
        std::str::from_utf8(b)
            .map_err(|e| e.to_string())?
            .parse::<DocumentMut>()
            .map_err(|e| e.to_string())
    };
    let fresh = parse(fresh).map_err(ApiError::internal)?;
    let servers: Vec<(String, Item)> = fresh
        .get("mcp_servers")
        .and_then(Item::as_table)
        .map(|t| t.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())
        .unwrap_or_default();
    let mut doc = match current {
        Some(bytes) => parse(bytes).map_err(|e| unreadable(rel, "TOML", e))?,
        None => fresh.clone(),
    };
    let had = doc.contains_key("mcp_servers");
    if !had {
        let mut t = Table::new();
        t.set_implicit(true);
        doc.insert("mcp_servers", Item::Table(t));
    }
    let table = doc["mcp_servers"]
        .as_table_mut()
        .ok_or_else(|| unreadable(rel, "TOML", "mcp_servers is not a table"))?;
    let same = |a: &Item, b: &Item| a.to_string().trim() == b.to_string().trim();
    for (name, item) in &servers {
        if !previous.contains(name) && table.get(name).is_some_and(|v| !same(v, item)) {
            return Err(taken(rel, name));
        }
    }
    for name in previous {
        table.remove(name);
    }
    for (name, item) in servers {
        table.insert(&name, item);
    }
    if table.is_empty() && !had {
        doc.remove("mcp_servers");
    }
    Ok(doc.to_string().into_bytes())
}

fn merge_yaml(
    rel: &str,
    current: Option<&[u8]>,
    fresh: &[u8],
    previous: &[String],
) -> Result<Vec<u8>, ApiError> {
    use serde_yaml::{Mapping, Value};
    let fresh: Value =
        serde_yaml::from_slice(fresh).map_err(|e| ApiError::internal(e.to_string()))?;
    let servers: Mapping = fresh
        .get("extensions")
        .and_then(Value::as_mapping)
        .cloned()
        .unwrap_or_default();
    let mut doc = match current {
        Some(bytes) if !bytes.iter().all(u8::is_ascii_whitespace) => {
            serde_yaml::from_slice::<Value>(bytes).map_err(|e| unreadable(rel, "YAML", e))?
        }
        _ => fresh.clone(),
    };
    let top = doc
        .as_mapping_mut()
        .ok_or_else(|| unreadable(rel, "a YAML mapping", "another YAML value"))?;
    let key = Value::String("extensions".into());
    let had = top.contains_key(&key);
    if !had || top.get(&key).is_some_and(Value::is_null) {
        top.insert(key.clone(), Value::Mapping(Mapping::new()));
    }
    let map = top
        .get_mut(&key)
        .and_then(Value::as_mapping_mut)
        .ok_or_else(|| unreadable(rel, "YAML", "extensions is not a mapping"))?;
    for (name, value) in &servers {
        let known = name
            .as_str()
            .is_some_and(|n| previous.iter().any(|p| p == n));
        if !known && map.get(name).is_some_and(|v| v != value) {
            return Err(taken(rel, name.as_str().unwrap_or_default()));
        }
    }
    for name in previous {
        map.remove(Value::String(name.clone()));
    }
    for (name, value) in servers {
        map.insert(name, value);
    }
    if map.is_empty() && !had {
        top.remove(&key);
    }
    serde_yaml::to_string(&doc)
        .map(String::into_bytes)
        .map_err(|e| ApiError::internal(e.to_string()))
}

// ── Resolving a sandbox's set ─────────────────────────────────────────────

/// How a server that signs in through the app is reached.
#[derive(Clone, Copy)]
enum Via<'a> {
    /// No sign-in proxy: such a server is refused.
    Off,
    /// A check only: no route is made.
    Check(&'a Broker),
    /// `sandbox`'s route through the proxy (made when new).
    Route(&'a Broker, &'a str),
}

fn resolve_via<'a>(
    entries: &'a [McpEntry],
    picks: &EntryPicks,
    yml: &[String],
    store: &dyn SecretStore,
    via: Via<'_>,
) -> Result<Vec<(&'a McpEntry, McpServerConfig)>, ApiError> {
    mcp_store::effective(entries, picks)
        .into_iter()
        .map(|e| {
            if yml.iter().any(|y| y == &e.name) {
                return Err(conflict(format!(
                    "MCP server {} is set by the sandbox's sandbox.yml; the store server of the same name can't be added too. Rename it in the store.",
                    e.name
                )));
            }
            let route = match (e.auth.is_oauth(), via) {
                (false, _) | (true, Via::Off) => None,
                (true, Via::Check(b)) => Some(b.check_route(e)?),
                (true, Via::Route(b, sandbox)) => Some(b.route(sandbox, e)?),
            };
            mcp_store::resolve(e, store, route.as_ref())
                .map(|cfg| (e, cfg))
                .map_err(conflict)
        })
        .collect()
}

/// The servers a sandbox with `picks` uses, resolved for its config (secret
/// values from `store`). A store server named like one of `yml` (set by the
/// sandbox's `sandbox.yml`) is refused, as is a secret that can't be read.
/// A server that signs in through the app gets `sandbox`'s route through
/// `broker`'s proxy (refused when it isn't running).
pub fn resolve<'a>(
    entries: &'a [McpEntry],
    picks: &EntryPicks,
    yml: &[String],
    store: &dyn SecretStore,
    sandbox: &str,
    broker: Option<&Broker>,
) -> Result<Vec<(&'a McpEntry, McpServerConfig)>, ApiError> {
    let via = match broker {
        Some(b) => Via::Route(b, sandbox),
        None => Via::Off,
    };
    resolve_via(entries, picks, yml, store, via)
}

/// The New sandbox sheet's check before Create: the message
/// [`prepare_create`] would refuse with, else `None`. It makes no route.
pub fn check_picks(
    entries: &[McpEntry],
    picks: &EntryPicks,
    store: &dyn SecretStore,
    broker: Option<&Broker>,
) -> Option<String> {
    let via = broker.map_or(Via::Off, Via::Check);
    resolve_via(entries, picks, &[], store, via)
        .err()
        .map(|e| e.message)
}

/// The servers `record` has its sandbox reach through the app's proxy: the
/// store's OAuth servers it applied that its agent can use (an SSE server
/// Codex, Goose or OpenCode skip is not one).
pub fn routed(entries: &[McpEntry], record: &SandboxMcp) -> BTreeSet<String> {
    entries
        .iter()
        .filter(|e| e.auth.is_oauth() && record.applied_hashes.contains_key(&e.id))
        .filter(|e| {
            record
                .agent_type
                .is_none_or(|a| supported(a) && agent_supports(a, e.transport.kind()))
        })
        .map(|e| e.id.clone())
        .collect()
}

/// Revoke `sandbox`'s routes through `broker`'s proxy to every server not
/// in `keep` (a failure is logged: what it guards already happened). No
/// proxy: nothing to revoke.
pub fn prune_routes(broker: Option<&Broker>, sandbox: &str, keep: &BTreeSet<String>) {
    let Some(b) = broker else {
        return;
    };
    for id in b.routes.entries_of(sandbox) {
        if keep.contains(&id) {
            continue;
        }
        if let Err(e) = b.routes.revoke(sandbox, &id) {
            eprintln!(
                "nanosb-desktop: {sandbox}: the route to MCP server {id} was not revoked: {}",
                e.message
            );
        }
    }
}

/// [`prune_routes`] to what `sandbox`'s saved record names (no record: no
/// route is kept; one that can't be read: nothing is revoked). After a
/// create or recreate that was refused or failed.
pub fn prune_to_saved(home: &Path, broker: Option<&Broker>, sandbox: &str, entries: &[McpEntry]) {
    if broker.is_none() {
        return;
    }
    let keep = match load(home, sandbox) {
        Ok(Some(r)) => routed(entries, &r),
        Ok(None) => BTreeSet::new(),
        Err(e) => {
            eprintln!(
                "nanosb-desktop: {sandbox}: its MCP routes were not checked: {}",
                e.message
            );
            return;
        }
    };
    prune_routes(broker, sandbox, &keep);
}

fn hashes(list: &[(&McpEntry, McpServerConfig)]) -> BTreeMap<String, String> {
    list.iter()
        .map(|(e, _)| (e.id.clone(), mcp_store::config_hash(e)))
        .collect()
}

/// The names `agent` gets of `list` (a transport it can't use is skipped).
fn names_for(agent: AgentType, list: &[(&McpEntry, McpServerConfig)]) -> Vec<String> {
    if !supported(agent) {
        return Vec::new();
    }
    let mut out: Vec<String> = list
        .iter()
        .filter(|(_, c)| agent_supports(agent, c.transport))
        .map(|(e, _)| e.name.clone())
        .collect();
    out.sort();
    out
}

/// Add `picks` (plus the store's defaults) to `config`'s agent config for
/// its create. Returns the record [`record_created`] saves once it exists.
pub fn prepare_create(
    entries: &[McpEntry],
    picks: &EntryPicks,
    store: &dyn SecretStore,
    sandbox: &str,
    broker: Option<&Broker>,
    config: &mut sandbox::AgentSandboxConfig,
) -> Result<SandboxMcp, ApiError> {
    let mut agent = nanosb_host::agent::resolved_or_default(config);
    let yml: Vec<YmlServer> = {
        let mut v: Vec<YmlServer> = agent
            .mcp_servers
            .iter()
            .map(|(n, c)| YmlServer::of(n, c))
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    };
    let yml_names: Vec<String> = yml.iter().map(|y| y.name.clone()).collect();
    let resolved = resolve(entries, picks, &yml_names, store, sandbox, broker)?;
    let agent_type = config.agent_type.unwrap_or(AgentType::Claude);
    if !resolved.is_empty() {
        for (e, cfg) in &resolved {
            agent.mcp_servers.insert(e.name.clone(), cfg.clone());
        }
        config.resolved_agent = Some(agent);
    }
    Ok(SandboxMcp {
        picks: picks.clone(),
        written: names_for(agent_type, &resolved),
        file: mcp_file(agent_type),
        applied_hashes: hashes(&resolved),
        agent_type: Some(agent_type),
        yml,
        ..SandboxMcp::default()
    })
}

/// [`prepare_create`] for the app's recreate of a sandbox with the record
/// `saved`: its picks with the store's current servers.
pub fn prepare_recreate(
    entries: &[McpEntry],
    saved: &SandboxMcp,
    store: &dyn SecretStore,
    sandbox: &str,
    broker: Option<&Broker>,
    config: &mut sandbox::AgentSandboxConfig,
) -> Result<SandboxMcp, ApiError> {
    prepare_create(entries, &saved.picks, store, sandbox, broker, config)
}

/// The record of an Import sandbox.yml entry: its own servers (read-only),
/// and every store default excluded (the file says what it gets).
pub fn prepare_import(entries: &[McpEntry], config: &sandbox::AgentSandboxConfig) -> SandboxMcp {
    let picks = EntryPicks {
        picked: Vec::new(),
        excluded: entries
            .iter()
            .filter(|e| e.default)
            .map(|e| e.id.clone())
            .collect(),
    };
    let agent = nanosb_host::agent::resolved_or_default(config);
    let mut yml: Vec<YmlServer> = agent
        .mcp_servers
        .iter()
        .map(|(n, c)| YmlServer::of(n, c))
        .collect();
    yml.sort_by(|a, b| a.name.cmp(&b.name));
    let agent_type = config.agent_type.unwrap_or(AgentType::Claude);
    SandboxMcp {
        picks,
        file: mcp_file(agent_type),
        agent_type: Some(agent_type),
        yml,
        ..SandboxMcp::default()
    }
}

/// Owner-only (0600) for `state/<rel>` when it is a plain file.
fn private(state: &Path, rel: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let Ok(file) = crate::sandbox_skills::inside(state, rel) else {
        return Ok(());
    };
    match std::fs::symlink_metadata(&file) {
        Ok(m) if m.is_file() => {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))
        }
        _ => Ok(()),
    }
}

/// Save `record` for the created (or recreated) `sandbox` at `sandbox_dir`,
/// applied at `now_ms`; its agent's MCP file is made owner-only when the
/// app wrote servers into it (a value from the vault may be in it).
pub fn record_created(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    record: SandboxMcp,
    now_ms: u64,
) -> Result<(), ApiError> {
    let _g = guard();
    if let (Some(rel), false) = (&record.file, record.written.is_empty()) {
        private(&sandbox_dir.join("state"), rel)
            .map_err(|e| conflict(format!("could not make {rel} private: {e}")))?;
    }
    save(
        home,
        sandbox,
        &SandboxMcp {
            applied_ms: now_ms,
            restart_pending: false,
            ..record
        },
    )
}

/// Save `picks` as `sandbox`'s choice without changing its config (the
/// panel's error dialog before a Recreate; an import that only started).
pub fn save_picks(
    home: &Path,
    sandbox: &str,
    picks: &EntryPicks,
    base: Option<&SandboxMcp>,
) -> Result<(), ApiError> {
    let _g = guard();
    let mut file = load(home, sandbox)?
        .or_else(|| base.cloned())
        .unwrap_or_default();
    file.picks = picks.clone();
    if let Some(b) = base {
        if file.agent_type.is_none() {
            file.agent_type = b.agent_type;
        }
        file.yml = b.yml.clone();
    }
    save(home, sandbox, &file)
}

/// What [`drop_server`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dropped {
    pub updated: Vec<String>,
    pub unreadable: Vec<String>,
}

/// Remove server `id` (deleted from the store) from every sandbox's picks
/// and excludes; their configs keep it until Apply.
pub fn drop_server(home: &Path, id: &str) -> Dropped {
    let _g = guard();
    let mut out = Dropped::default();
    for name in sandboxes(home) {
        let mut file = match load(home, &name) {
            Ok(Some(f)) => f,
            Ok(None) => continue,
            Err(_) => {
                out.unreadable.push(name);
                continue;
            }
        };
        let before = file.picks.clone();
        file.picks.picked.retain(|p| p != id);
        file.picks.excluded.retain(|p| p != id);
        if file.picks != before {
            match save(home, &name, &file) {
                Ok(()) => out.updated.push(name),
                Err(_) => out.unreadable.push(name),
            }
        }
    }
    out
}

/// The sandboxes whose servers include `id` (picked, or a default not
/// excluded).
pub fn usage(home: &Path, entries: &[McpEntry], id: &str) -> Vec<String> {
    sandboxes(home)
        .into_iter()
        .filter(|name| {
            load(home, name).ok().flatten().is_some_and(|f| {
                mcp_store::effective(entries, &f.picks)
                    .iter()
                    .any(|e| e.id == id)
            })
        })
        .collect()
}

// ── Apply ─────────────────────────────────────────────────────────────────

/// What [`apply`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpApplyResult {
    /// Store servers now in the agent's config.
    pub servers: u32,
    /// Servers the agent skips (a transport it can't use).
    pub skipped: Vec<String>,
    /// The sandbox runs: its agent loads them after a restart.
    pub running: bool,
}

/// Apply `picks` to `sandbox` (folder `sandbox_dir`, its agent `fallback`
/// when the record names none): see the module doc. Refused before
/// anything changes when the agent is unknown or has no MCP, a server
/// can't be resolved, or the file can't be merged. A server that signs in
/// through the app gets the sandbox's route through `broker`'s proxy;
/// afterwards the sandbox keeps routes only to such servers its agent's
/// file names ([`prune_routes`]): the new set once applied, the old one
/// when refused (plus the new one if the file was already written).
#[allow(clippy::too_many_arguments)]
pub fn apply(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    entries: &[McpEntry],
    picks: &EntryPicks,
    store: &dyn SecretStore,
    broker: Option<&Broker>,
    fallback: Option<AgentType>,
    running: bool,
    now_ms: u64,
) -> Result<McpApplyResult, ApiError> {
    let _g = guard();
    let old = load(home, sandbox)?.unwrap_or_default();
    let mut in_file = None;
    let result = apply_locked(
        home,
        sandbox_dir,
        sandbox,
        entries,
        picks,
        store,
        broker,
        fallback,
        running,
        now_ms,
        &old,
        &mut in_file,
    );
    let keep = match &result {
        Ok((_, record)) => routed(entries, record),
        Err(_) => {
            let mut keep = routed(entries, &old);
            keep.extend(in_file.unwrap_or_default());
            keep
        }
    };
    prune_routes(broker, sandbox, &keep);
    result.map(|(r, _)| r)
}

/// [`apply`] with its lock held and `old` read. `in_file`: the routed
/// servers of the new set once its file is being written.
#[allow(clippy::too_many_arguments)]
fn apply_locked(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    entries: &[McpEntry],
    picks: &EntryPicks,
    store: &dyn SecretStore,
    broker: Option<&Broker>,
    fallback: Option<AgentType>,
    running: bool,
    now_ms: u64,
    old: &SandboxMcp,
    in_file: &mut Option<BTreeSet<String>>,
) -> Result<(McpApplyResult, SandboxMcp), ApiError> {
    let agent = old.agent_type.or(fallback).ok_or_else(|| {
        conflict(format!(
            "The app can't tell which agent {sandbox} runs, so its MCP servers were not changed. Recreate it in the app, or import its sandbox.yml again."
        ))
    })?;
    let (Some(sec), Some(rel)) = (section(agent), mcp_file(agent)) else {
        return Err(conflict(format!(
            "{sandbox}'s agent can't use MCP servers."
        )));
    };
    let yml: Vec<String> = old.yml.iter().map(|y| y.name.clone()).collect();
    let resolved = resolve(entries, picks, &yml, store, sandbox, broker)?;
    let servers: HashMap<String, McpServerConfig> = resolved
        .iter()
        .map(|(e, c)| (e.name.clone(), c.clone()))
        .collect();
    let written = names_for(agent, &resolved);
    let skipped: Vec<String> = resolved
        .iter()
        .filter(|(e, _)| !written.contains(&e.name))
        .map(|(e, _)| e.name.clone())
        .collect();
    let fresh = generated(agent, &servers).unwrap_or_default();
    let state = sandbox_dir.join("state");
    let file = crate::sandbox_skills::inside(&state, &rel)?;
    let current = match std::fs::symlink_metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(conflict(format!("could not check {rel}: {e}"))),
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
            return Err(conflict(format!(
                "{rel} in the sandbox is not a regular file, so the app does not write it. Remove it or recreate the sandbox."
            )))
        }
        Ok(_) => Some(
            std::fs::read(&file).map_err(|e| conflict(format!("could not read {rel}: {e}")))?,
        ),
    };
    // The names the app wrote before (a record from another file counts
    // nothing there).
    let previous: Vec<String> = if old.file.as_deref() == Some(rel.as_str()) {
        old.written.clone()
    } else {
        Vec::new()
    };
    let merged = merge(sec, &rel, current.as_deref(), &fresh, &previous)?;
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| conflict(format!("could not write {rel}: {e}")))?;
    }
    let file = crate::sandbox_skills::inside(&state, &rel)?;
    let record = SandboxMcp {
        version: SANDBOX_MCP_VERSION,
        picks: picks.clone(),
        written: written.clone(),
        file: Some(rel.clone()),
        applied_hashes: hashes(&resolved),
        restart_pending: running,
        applied_ms: now_ms,
        agent_type: Some(agent),
        yml: old.yml.clone(),
    };
    *in_file = Some(routed(entries, &record));
    crate::sandbox_skills::write_atomic_mode(&file, &merged, 0o600)
        .map_err(|e| conflict(format!("could not write {rel}: {e}")))?;
    save(home, sandbox, &record)?;
    Ok((
        McpApplyResult {
            servers: u32::try_from(written.len()).unwrap_or(u32::MAX),
            skipped,
            running,
        },
        record,
    ))
}

/// `sandbox` started from a request made at `started_ms`: a pending
/// restart applied before then is done. `true` when it cleared one.
pub fn mark_started(home: &Path, sandbox: &str, started_ms: u64) -> Result<bool, ApiError> {
    let _g = guard();
    let Some(mut file) = load(home, sandbox)? else {
        return Ok(false);
    };
    if !file.restart_pending || started_ms < file.applied_ms {
        return Ok(false);
    }
    file.restart_pending = false;
    save(home, sandbox, &file)?;
    Ok(true)
}

// ── The panel ─────────────────────────────────────────────────────────────

/// A sandbox's MCP servers for its side panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxMcpView {
    pub sandbox: String,
    /// Its servers can be changed: created or imported in the app, or any
    /// other sandbox whose agent uses MCP servers ([`adopt`]).
    pub managed: bool,
    /// Its agent reads MCP servers (`false`: Aider, the oh-my agents, or
    /// an agent the app can't tell).
    pub supported: bool,
    /// Its agent (`claude`, …) when known.
    pub agent: Option<String>,
    /// The store servers it uses now.
    pub effective: Vec<McpEntry>,
    pub picks: EntryPicks,
    pub pending_changes: u32,
    pub pending_ids: Vec<String>,
    pub restart_pending: bool,
    /// Servers its `sandbox.yml` sets (read-only rows).
    pub yml: Vec<YmlServer>,
    /// Store server ids its agent skips (a transport it can't use).
    pub skipped_ids: Vec<String>,
    /// Store server ids whose name its `sandbox.yml` already uses.
    pub conflict_ids: Vec<String>,
    pub can_recreate: bool,
}

/// `sandbox`'s MCP servers for its panel. `managed`: created or imported
/// in the app. `fallback`: its agent when the record names none. `yml`:
/// its sandbox.yml servers when the record has none (an unmanaged one).
/// The record a sandbox the app did not create starts from, so its MCP
/// servers can be managed too: its agent, its sandbox.yml's servers
/// (read-only rows; a store server named like one can't be ticked), and
/// the store's defaults excluded, so nothing is staged until a box is
/// ticked. Apply then changes only the servers the app writes and refuses
/// a name the agent's file already has with other settings. `None` for an
/// agent with no MCP servers.
pub fn adopt(entries: &[McpEntry], agent: AgentType, yml: &[YmlServer]) -> Option<SandboxMcp> {
    supported(agent).then(|| SandboxMcp {
        picks: EntryPicks {
            picked: Vec::new(),
            excluded: entries
                .iter()
                .filter(|e| e.default)
                .map(|e| e.id.clone())
                .collect(),
        },
        agent_type: Some(agent),
        yml: yml.to_vec(),
        ..SandboxMcp::default()
    })
}

#[allow(clippy::too_many_arguments)]
pub fn view(
    home: &Path,
    sandbox_dir: &Path,
    sandbox: &str,
    entries: &[McpEntry],
    managed: bool,
    fallback: Option<AgentType>,
    yml: Vec<YmlServer>,
    can_recreate: bool,
) -> Result<SandboxMcpView, ApiError> {
    path(home, sandbox)?;
    // A sandbox the app did not create is managed from the record it would
    // start from ([`adopt`]) when its agent can use MCP servers.
    let base = if managed {
        None
    } else {
        fallback.and_then(|a| adopt(entries, a, &yml))
    };
    let managed = managed || base.is_some();
    let mut file = match base {
        Some(b) => b,
        None if managed => load(home, sandbox)?.unwrap_or_default(),
        None => SandboxMcp::default(),
    };
    let agent = file.agent_type.or(fallback);
    if file.restart_pending {
        let started =
            nanosb_host::supervisor::client::SupervisorClient::at(sandbox_dir.to_path_buf())
                .read_state()
                .and_then(|s| crate::watchers::parse_started_at_ms(&s.started_at));
        if let Some(ms) = started {
            if mark_started(home, sandbox, ms)? {
                file.restart_pending = false;
            }
        }
    }
    let yml = if file.yml.is_empty() {
        yml
    } else {
        file.yml.clone()
    };
    let effective: Vec<McpEntry> = if managed {
        mcp_store::effective(entries, &file.picks)
            .into_iter()
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let mut pending_ids: Vec<String> = effective
        .iter()
        .filter(|e| file.applied_hashes.get(&e.id) != Some(&mcp_store::config_hash(e)))
        .map(|e| e.id.clone())
        .chain(
            file.applied_hashes
                .keys()
                .filter(|id| !effective.iter().any(|e| &e.id == *id))
                .cloned(),
        )
        .collect();
    pending_ids.sort();
    pending_ids.dedup();
    let yml_names: BTreeSet<&str> = yml.iter().map(|y| y.name.as_str()).collect();
    Ok(SandboxMcpView {
        sandbox: sandbox.to_string(),
        managed,
        supported: agent.is_some_and(supported),
        agent: agent.map(|a| a.to_string()),
        skipped_ids: entries
            .iter()
            .filter(|e| agent.is_some_and(|a| !agent_supports(a, e.transport.kind())))
            .map(|e| e.id.clone())
            .collect(),
        conflict_ids: entries
            .iter()
            .filter(|e| yml_names.contains(e.name.as_str()))
            .map(|e| e.id.clone())
            .collect(),
        effective,
        picks: file.picks,
        pending_changes: u32::try_from(pending_ids.len()).unwrap_or(u32::MAX),
        pending_ids,
        restart_pending: file.restart_pending,
        yml,
        can_recreate,
    })
}

#[cfg(test)]
#[path = "sandbox_mcp_tests.rs"]
mod tests;
