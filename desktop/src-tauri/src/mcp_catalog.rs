//! MCP catalogs, imports and Test connection for the MCP store.
//!
//! **Catalogs.** A catalog is a registry serving the MCP registry API: the
//! built-in official registry (`https://registry.modelcontextprotocol.io`,
//! `NANOSB_MCP_REGISTRY_URL` overrides it) or a URL the user adds. The
//! list is `GET <url>/v0.1/servers?version=latest&limit=…[&search=…]`,
//! answering `{servers: [{server: {name, description, title, version,
//! websiteUrl, packages[], remotes[]}, _meta}], metadata: {nextCursor,
//! count}}` (field names as the registry serves them, camelCase). Each
//! server becomes one [`CatalogMcp`] with one [`CatalogOption`] per way to
//! run it: each remote (`streamable-http` → Remote, `sse`) and each stdio
//! package the app can start (`npm` → `npx -y <id>@<v>`, `pypi` →
//! `uvx <id>==<v>`, `oci` → `docker run -i --rm <id>:<v>`, else its
//! `runtimeHint`). Its env variables and headers become rows (`isSecret`
//! → Secret); a required one with no value makes the option need input.
//!
//! **Cache.** `$NANOSB_HOME/desktop/mcp-catalog.json` keeps each catalog's
//! first page (no search) for 24 h; a failed fetch is retried after 10 min
//! or on Refresh, and the cached page is used meanwhile (`offline`). A
//! search asks the catalogs; when one can't be reached, its cached page is
//! filtered instead.
//!
//! **Import.** [`import_scan`] reads the MCP servers of another tool's
//! config: `mcpServers` in `.mcp.json`, `claude_desktop_config.json`,
//! Cursor's `mcp.json` (and VS Code's `servers`), or `[mcp_servers.*]` in
//! Codex's `config.toml`.
//!
//! **Test connection** ([`test_remote`]): an MCP `initialize` to a remote
//! server's URL with its headers (Streamable HTTP; for `sse`, the event
//! stream's endpoint), then `tools/list`, within [`TEST_TIMEOUT`]. A local
//! server is never started on the host.

use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::mcp_store::{
    self, McpEntry, McpInput, McpItemInput, McpSource, McpTransportInput, McpTransportSetting,
};

/// The cache's file name in `$NANOSB_HOME/desktop`.
pub const CATALOG_FILE: &str = "mcp-catalog.json";
/// How long a cached page is used (24 h).
pub const CATALOG_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;
/// After a failed fetch, how long the cache is used before trying again.
pub const CATALOG_RETRY_MS: u64 = 10 * 60 * 1000;
/// Servers asked for per page.
pub const PAGE_LIMIT: u32 = 100;
/// Test connection's whole budget.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(8);
/// The MCP protocol version the test asks for.
const PROTOCOL_VERSION: &str = "2025-06-18";

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

// ── The registry API ──────────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RegPage {
    servers: Vec<RegItem>,
    metadata: RegMeta,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RegMeta {
    next_cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RegItem {
    server: RegServer,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RegServer {
    name: String,
    description: String,
    title: Option<String>,
    version: Option<String>,
    website_url: Option<String>,
    packages: Vec<RegPackage>,
    remotes: Vec<RegRemote>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RegPackage {
    registry_type: String,
    identifier: String,
    version: Option<String>,
    runtime_hint: Option<String>,
    transport: RegRemote,
    environment_variables: Vec<KvInput>,
    package_arguments: Vec<ArgInput>,
    runtime_arguments: Vec<ArgInput>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RegRemote {
    #[serde(rename = "type")]
    kind: String,
    url: Option<String>,
    headers: Vec<KvInput>,
    /// The URL's `{name}` placeholders.
    variables: BTreeMap<String, VarInput>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct KvInput {
    name: String,
    description: Option<String>,
    is_required: bool,
    is_secret: bool,
    default: Option<String>,
    value: Option<String>,
    /// The value's `{name}` placeholders (`Bearer {api_key}`).
    variables: BTreeMap<String, VarInput>,
}

/// A `{name}` placeholder's input.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct VarInput {
    description: Option<String>,
    is_required: bool,
    is_secret: bool,
    default: Option<String>,
    value: Option<String>,
}

/// The `{name}` placeholders in `text`, in order.
fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i + 1..].find('}') else {
            break;
        };
        let name = &rest[i + 1..i + 1 + j];
        if !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
            && !out.iter().any(|n| n == name)
        {
            out.push(name.to_string());
        }
        rest = &rest[i + 1 + j + 1..];
    }
    out
}

/// `text` with every placeholder that has a value or default filled in.
fn fill(text: &str, vars: &BTreeMap<String, VarInput>) -> String {
    let mut out = text.to_string();
    for (name, v) in vars {
        if let Some(val) = v.value.clone().or_else(|| v.default.clone()) {
            out = out.replace(&format!("{{{name}}}"), &val);
        }
    }
    out
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ArgInput {
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    value: Option<String>,
    default: Option<String>,
}

/// One way to run a catalog server, as the New server dialog is filled in
/// with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogOption {
    /// "Remote", "Remote (SSE)", "npm", "PyPI", "Docker", …
    pub label: String,
    pub input: McpInput,
    /// A required env variable or header has no value yet: the dialog
    /// opens to fill it in.
    pub needs_input: bool,
    /// Each env variable's or header's description from the catalog.
    pub notes: BTreeMap<String, String>,
}

/// A catalog server as the Add servers sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogMcp {
    pub source_id: String,
    pub source_name: String,
    /// The registry's name (`io.github.user/weather`).
    pub server: String,
    pub title: String,
    pub description: String,
    pub version: Option<String>,
    pub website_url: Option<String>,
    /// Ways to run it, remote first (none: it can't be added).
    pub options: Vec<CatalogOption>,
    /// The store server added from it, if any (filled in per call).
    #[serde(default)]
    pub installed_id: Option<String>,
}

/// The catalog as the Add servers sheet shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpCatalogList {
    pub items: Vec<CatalogMcp>,
    /// When the oldest listed catalog's page was fetched (0: never).
    #[ts(type = "number")]
    pub fetched_ms: u64,
    /// A catalog could not be reached: its items are cached (or none).
    pub offline: bool,
    /// Each catalog's error (`<name>: <why>`).
    pub errors: Vec<String>,
}

/// A store name from a registry name: its last part, other characters as
/// `-`, at most 64 (`io.github.x/my.server` → `my-server`).
pub fn store_name(server: &str) -> String {
    let last = server.rsplit('/').next().unwrap_or(server);
    let mut out: String = last
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    out = out.trim_start_matches(['-', '_']).to_string();
    out.truncate(64);
    if out.is_empty() {
        "server".into()
    } else {
        out
    }
}

/// The env variables or headers of a catalog option. Each is one of:
///
/// - a fixed value (`value` / `default`, placeholders filled in) — sent as is;
/// - a value template with one placeholder left (`Bearer {api_key}`): the
///   user types the placeholder's value and it is sent through `format`
///   (`Bearer {}`), a secret when the item or the placeholder is, and
///   required (a template without its value is no use);
/// - no value: what the user types, required when the catalog says so and
///   left out when it is not given (an optional API key).
///
/// The second value is whether one of them must be typed before it can be
/// added (the dialog opens).
fn kv_items(list: &[KvInput], notes: &mut BTreeMap<String, String>) -> (Vec<McpItemInput>, bool) {
    let mut needs = false;
    let items = list
        .iter()
        .filter(|k| !k.name.is_empty())
        .map(|k| {
            let mut note = k.description.clone().filter(|d| !d.is_empty());
            let raw = k
                .value
                .clone()
                .or_else(|| k.default.clone())
                .filter(|v| !v.is_empty());
            let item = match raw.map(|v| fill(&v, &k.variables)) {
                None => McpItemInput {
                    key: k.name.clone(),
                    value: None,
                    secret: k.is_secret,
                    required: k.is_required,
                    format: None,
                },
                Some(v) => match placeholders(&v).as_slice() {
                    [] => McpItemInput {
                        key: k.name.clone(),
                        value: Some(v),
                        secret: k.is_secret,
                        required: k.is_required,
                        format: None,
                    },
                    [one] => {
                        let var = k.variables.get(one);
                        if let Some(d) = var
                            .and_then(|x| x.description.clone())
                            .filter(|d| !d.is_empty())
                        {
                            note = Some(d);
                        }
                        let looks_secret = {
                            let n = one.to_ascii_lowercase();
                            ["key", "token", "secret", "password"]
                                .iter()
                                .any(|w| n.contains(w))
                        };
                        McpItemInput {
                            key: k.name.clone(),
                            value: None,
                            secret: k.is_secret || var.is_some_and(|x| x.is_secret) || looks_secret,
                            required: true,
                            format: Some(v.replacen(&format!("{{{one}}}"), "{}", 1)),
                        }
                    }
                    // Several placeholders: written out for the user to fill in.
                    _ => McpItemInput {
                        key: k.name.clone(),
                        value: Some(v.clone()),
                        secret: k.is_secret,
                        required: true,
                        format: None,
                    },
                },
            };
            let unfilled = item
                .value
                .as_deref()
                .is_some_and(|v| !placeholders(v).is_empty());
            if (item.required && item.value.is_none()) || unfilled {
                needs = true;
            }
            if let Some(n) = note {
                notes.insert(k.name.clone(), n);
            }
            item
        })
        .collect();
    (items, needs)
}

fn args_of(list: &[ArgInput]) -> Vec<String> {
    let mut out = Vec::new();
    for a in list {
        let v = a.value.clone().or_else(|| a.default.clone());
        match (a.kind.as_str(), &a.name, v) {
            ("named", Some(n), Some(v)) => {
                out.push(n.clone());
                out.push(v);
            }
            ("named", Some(n), None) => out.push(n.clone()),
            (_, _, Some(v)) => out.push(v),
            _ => {}
        }
    }
    out
}

fn options_of(s: &RegServer) -> Vec<CatalogOption> {
    let name = store_name(&s.name);
    let description = s.description.clone();
    let mut out = Vec::new();
    for r in &s.remotes {
        let Some(url) = r.url.clone().filter(|u| !u.is_empty()) else {
            continue;
        };
        let url = fill(&url, &r.variables);
        let (label, sse) = match r.kind.as_str() {
            "streamable-http" | "http" => ("Remote", false),
            "sse" => ("Remote (SSE)", true),
            _ => continue,
        };
        let mut notes = BTreeMap::new();
        let (headers, mut needs) = kv_items(&r.headers, &mut notes);
        // A URL with a {variable} left is filled in by the user.
        if !placeholders(&url).is_empty() {
            needs = true;
            for (n, v) in &r.variables {
                if let Some(d) = v.description.clone().filter(|d| !d.is_empty()) {
                    notes.insert(format!("{{{n}}}"), d);
                }
            }
        }
        out.push(CatalogOption {
            label: label.into(),
            input: McpInput {
                id: None,
                name: name.clone(),
                description: description.clone(),
                transport: if sse {
                    McpTransportInput::Sse { url, headers }
                } else {
                    McpTransportInput::Http { url, headers }
                },
                default: false,
                auth: Default::default(),
            },
            needs_input: needs,
            notes,
        });
    }
    for p in &s.packages {
        if !(p.transport.kind.is_empty() || p.transport.kind == "stdio") || p.identifier.is_empty()
        {
            continue;
        }
        let v = p.version.clone().filter(|v| !v.is_empty() && v != "latest");
        let runtime = args_of(&p.runtime_arguments);
        let pkg = args_of(&p.package_arguments);
        let (label, command, mut args) = match p.registry_type.as_str() {
            "npm" => (
                "npm",
                "npx".to_string(),
                vec![
                    "-y".to_string(),
                    match &v {
                        Some(v) => format!("{}@{v}", p.identifier),
                        None => p.identifier.clone(),
                    },
                ],
            ),
            "pypi" => (
                "PyPI",
                "uvx".to_string(),
                vec![match &v {
                    Some(v) => format!("{}=={v}", p.identifier),
                    None => p.identifier.clone(),
                }],
            ),
            "oci" => {
                let mut a = vec!["run".to_string(), "-i".to_string(), "--rm".to_string()];
                a.extend(runtime.iter().cloned());
                a.push(match &v {
                    Some(v) if !p.identifier.contains(':') => format!("{}:{v}", p.identifier),
                    _ => p.identifier.clone(),
                });
                ("Docker", "docker".to_string(), a)
            }
            _ => match p.runtime_hint.clone().filter(|h| !h.is_empty()) {
                Some(hint) => {
                    let mut a = runtime.clone();
                    a.push(p.identifier.clone());
                    ("Package", hint, a)
                }
                None => continue,
            },
        };
        if p.registry_type == "npm" || p.registry_type == "pypi" {
            // Runtime arguments go before the package.
            let mut a = runtime.clone();
            a.append(&mut args);
            args = a;
        }
        args.extend(pkg);
        let mut notes = BTreeMap::new();
        let (env, needs) = kv_items(&p.environment_variables, &mut notes);
        out.push(CatalogOption {
            label: label.into(),
            input: McpInput {
                id: None,
                name: name.clone(),
                description: description.clone(),
                transport: McpTransportInput::Stdio { command, args, env },
                default: false,
                auth: Default::default(),
            },
            needs_input: needs,
            notes,
        });
    }
    out
}

fn item_of(source_id: &str, source_name: &str, s: &RegServer) -> CatalogMcp {
    CatalogMcp {
        source_id: source_id.into(),
        source_name: source_name.into(),
        server: s.name.clone(),
        title: s
            .title
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| store_name(&s.name)),
        description: s.description.clone(),
        version: s.version.clone(),
        website_url: s.website_url.clone(),
        options: options_of(s),
        installed_id: None,
    }
}

/// The servers URL of a registry at `base` (a trailing `/` and a given
/// `/v0.1/servers` or `/v0/servers` are taken as they are).
pub fn servers_url(base: &str) -> String {
    let b = base.trim_end_matches('/');
    if b.ends_with("/servers") {
        b.to_string()
    } else {
        format!("{b}/v0.1/servers")
    }
}

fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// One page of `base`'s servers (`search`: a name substring), as catalog
/// items of catalog `source_id`. Only each server's latest version.
pub fn fetch_page(
    base: &str,
    source_id: &str,
    source_name: &str,
    search: Option<&str>,
    limit: u32,
) -> Result<(Vec<CatalogMcp>, Option<String>), String> {
    let mut url = format!("{}?version=latest&limit={limit}", servers_url(base));
    if let Some(q) = search.filter(|q| !q.trim().is_empty()) {
        url.push_str(&format!("&search={}", encode(q.trim())));
    }
    let mut resp = http_agent(Duration::from_secs(15))
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| format!("can't reach {base}: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("{base} answered HTTP {status}"));
    }
    let text = resp
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("can't read {base}'s answer: {e}"))?;
    let page: RegPage = serde_json::from_str(&text)
        .map_err(|e| format!("{base} did not answer with an MCP registry list ({e})"))?;
    let items = page
        .servers
        .iter()
        .filter(|i| !i.server.name.is_empty())
        .map(|i| item_of(source_id, source_name, &i.server))
        .collect();
    Ok((items, page.metadata.next_cursor))
}

// ── Cache and listing ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Cache {
    sources: BTreeMap<String, SourceCache>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct SourceCache {
    fetched_ms: u64,
    failed_ms: u64,
    error: Option<String>,
    items: Vec<CatalogMcp>,
}

impl SourceCache {
    fn failed(&self) -> bool {
        self.failed_ms > self.fetched_ms
    }
}

pub fn catalog_file(home: &Path) -> PathBuf {
    crate::persist::desktop_dir(home).join(CATALOG_FILE)
}

fn read_cache(home: &Path) -> Cache {
    std::fs::read_to_string(catalog_file(home))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_cache(home: &Path, cache: &Cache) {
    let file = catalog_file(home);
    let result = serde_json::to_vec_pretty(cache)
        .map_err(std::io::Error::other)
        .and_then(|b| crate::sandbox_skills::write_atomic(&file, &b));
    if let Err(e) = result {
        eprintln!("nanosb-desktop: could not write {}: {e}", file.display());
    }
}

fn cache_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A catalog as listed: id, name, URL, switch, built-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRow {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub builtin: bool,
}

/// Every catalog in listing order: the built-in (unless removed), then the
/// user's in the order added.
pub fn source_rows(stored: &[crate::skill_store::CatalogSetting]) -> Vec<SourceRow> {
    let mut rows: Vec<SourceRow> = mcp_store::BUILTIN_CATALOGS
        .iter()
        .filter(|(id, _, _)| !mcp_store::catalog_removed(stored, id))
        .map(|(id, name, _)| SourceRow {
            id: id.to_string(),
            name: name.to_string(),
            url: mcp_store::builtin_url(id).unwrap_or_default(),
            enabled: mcp_store::catalog_enabled(stored, id).unwrap_or(true),
            builtin: true,
        })
        .collect();
    rows.extend(stored.iter().filter(|c| !c.builtin).map(|c| SourceRow {
        id: c.id.clone(),
        name: c.name.clone(),
        url: c.url.clone(),
        enabled: c.enabled,
        builtin: false,
    }));
    rows
}

fn due(c: Option<&SourceCache>, refresh: bool, now: u64) -> bool {
    match c {
        _ if refresh => true,
        None => true,
        Some(c) if c.failed() => now.saturating_sub(c.failed_ms) >= CATALOG_RETRY_MS,
        Some(c) => now.saturating_sub(c.fetched_ms) >= CATALOG_MAX_AGE_MS,
    }
}

fn mark_installed(items: &mut [CatalogMcp], entries: &[McpEntry]) {
    for i in items {
        i.installed_id = entries
            .iter()
            .find(|e| match &e.source {
                McpSource::Catalog {
                    catalog, server, ..
                } => catalog == &i.source_id && server == &i.server,
                _ => false,
            })
            .map(|e| e.id.clone());
    }
}

/// The catalog of the switched-on `rows`: each one's cached first page
/// (fetched when due or on `refresh`), or with `query` a live search
/// (the cached page filtered when it can't be reached).
pub fn catalog(
    home: &Path,
    rows: &[SourceRow],
    entries: &[McpEntry],
    query: &str,
    refresh: bool,
    now: u64,
) -> McpCatalogList {
    let on: Vec<&SourceRow> = rows.iter().filter(|r| r.enabled).collect();
    let mut cache = read_cache(home);
    let mut changed = false;
    for r in &on {
        if due(cache.sources.get(&r.id), refresh, now) {
            let got = fetch_page(&r.url, &r.id, &r.name, None, PAGE_LIMIT);
            let c = cache.sources.entry(r.id.clone()).or_default();
            match got {
                Ok((items, _)) => {
                    c.items = items;
                    c.fetched_ms = now;
                    c.failed_ms = 0;
                    c.error = None;
                }
                Err(e) => {
                    c.failed_ms = now;
                    c.error = Some(e);
                }
            }
            changed = true;
        }
    }
    if changed {
        let _lock = cache_lock();
        let mut fresh = read_cache(home);
        for r in &on {
            if let Some(c) = cache.sources.get(&r.id) {
                fresh.sources.insert(r.id.clone(), c.clone());
            }
        }
        write_cache(home, &fresh);
    }
    let mut errors: Vec<String> = Vec::new();
    let mut offline = false;
    let mut items: Vec<CatalogMcp> = Vec::new();
    let q = query.trim().to_lowercase();
    for r in &on {
        let cached = cache.sources.get(&r.id).cloned().unwrap_or_default();
        if cached.failed() {
            offline = true;
            if let Some(e) = &cached.error {
                errors.push(format!("{}: {e}", r.name));
            }
        }
        if q.is_empty() {
            items.extend(cached.items);
            continue;
        }
        match fetch_page(&r.url, &r.id, &r.name, Some(&q), 50) {
            Ok((found, _)) => items.extend(found),
            Err(e) => {
                offline = true;
                errors.push(format!("{}: {e}", r.name));
                items.extend(cached.items.into_iter().filter(|i| {
                    i.server.to_lowercase().contains(&q)
                        || i.title.to_lowercase().contains(&q)
                        || i.description.to_lowercase().contains(&q)
                }));
            }
        }
    }
    errors.dedup();
    mark_installed(&mut items, entries);
    McpCatalogList {
        items,
        fetched_ms: on
            .iter()
            .filter_map(|r| cache.sources.get(&r.id).map(|c| c.fetched_ms))
            .filter(|f| *f > 0)
            .min()
            .unwrap_or(0),
        offline,
        errors,
    }
}

/// A catalog as the Catalogs sheet lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpCatalogEntry {
    pub id: String,
    pub name: String,
    pub url: String,
    pub enabled: bool,
    pub builtin: bool,
    /// Servers on its last good page (`None`: never fetched).
    pub count: Option<u32>,
    pub last_error: Option<String>,
    #[ts(type = "number")]
    pub fetched_ms: u64,
}

/// The catalogs with what the cache knows of each.
pub fn catalog_entries(home: &Path, rows: &[SourceRow]) -> Vec<McpCatalogEntry> {
    let cache = read_cache(home);
    rows.iter()
        .map(|r| {
            let c = cache.sources.get(&r.id);
            McpCatalogEntry {
                id: r.id.clone(),
                name: r.name.clone(),
                url: r.url.clone(),
                enabled: r.enabled,
                builtin: r.builtin,
                count: c
                    .filter(|c| c.fetched_ms > 0)
                    .map(|c| u32::try_from(c.items.len()).unwrap_or(u32::MAX)),
                last_error: c.filter(|c| c.failed()).and_then(|c| c.error.clone()),
                fetched_ms: c.map(|c| c.fetched_ms).unwrap_or(0),
            }
        })
        .collect()
}

/// Fetch catalog `row`'s first page now and cache it (adding or editing a
/// catalog checks it this way): its error when it fails.
pub fn check_source(home: &Path, row: &SourceRow, now: u64) -> Result<usize, String> {
    let (items, _) = fetch_page(&row.url, &row.id, &row.name, None, PAGE_LIMIT)?;
    let n = items.len();
    let _lock = cache_lock();
    let mut cache = read_cache(home);
    cache.sources.insert(
        row.id.clone(),
        SourceCache {
            fetched_ms: now,
            failed_ms: 0,
            error: None,
            items,
        },
    );
    write_cache(home, &cache);
    Ok(n)
}

/// Drop catalog `id`'s cached page.
pub fn forget_source(home: &Path, id: &str) {
    let _lock = cache_lock();
    let mut cache = read_cache(home);
    if cache.sources.remove(id).is_some() {
        write_cache(home, &cache);
    }
}

// ── Import ────────────────────────────────────────────────────────────────

/// A server an import scan found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpImportCandidate {
    /// The file it was read from.
    pub from: String,
    pub input: McpInput,
    /// Why it can't be added (a bad or taken name, an unknown shape).
    pub error: Option<String>,
}

/// A known config file of another tool, when it exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpImportLocation {
    pub label: String,
    pub path: String,
}

/// The other tools' MCP configs found under `home_dir` (and `project`'s
/// `.mcp.json`). `app_data` (Windows `%APPDATA%`) adds Claude Desktop's
/// `Claude\claude_desktop_config.json` there; Cursor and Codex sit under
/// the home folder (`%USERPROFILE%`) on Windows too.
pub fn import_locations(
    home_dir: &Path,
    app_data: Option<&Path>,
    project: Option<&Path>,
) -> Vec<McpImportLocation> {
    let mut list: Vec<(&str, PathBuf)> = vec![
        (
            "Claude Desktop",
            home_dir.join("Library/Application Support/Claude/claude_desktop_config.json"),
        ),
        (
            "Claude Desktop",
            home_dir.join(".config/Claude/claude_desktop_config.json"),
        ),
        // Joined per component: one separator style in the path shown.
        ("Cursor", home_dir.join(".cursor").join("mcp.json")),
        ("Codex", home_dir.join(".codex").join("config.toml")),
    ];
    if let Some(dir) = app_data {
        list.insert(
            0,
            (
                "Claude Desktop",
                dir.join("Claude").join("claude_desktop_config.json"),
            ),
        );
    }
    if let Some(p) = project {
        list.insert(0, ("Project .mcp.json", p.join(".mcp.json")));
    }
    list.into_iter()
        .filter(|(_, p)| p.is_file())
        .map(|(label, p)| McpImportLocation {
            label: label.into(),
            path: p.display().to_string(),
        })
        .collect()
}

/// A key whose value is better kept as a secret.
fn looks_secret(key: &str) -> bool {
    let k = key.to_ascii_uppercase();
    ["TOKEN", "KEY", "SECRET", "PASSWORD", "AUTH", "CREDENTIAL"]
        .iter()
        .any(|w| k.contains(w))
}

fn str_map(v: Option<&Value>) -> Vec<McpItemInput> {
    let mut items: Vec<McpItemInput> = v
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .map(|(k, v)| McpItemInput {
                    key: k.clone(),
                    value: Some(match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    }),
                    secret: looks_secret(k),
                    required: false,
                    format: None,
                })
                .collect()
        })
        .unwrap_or_default();
    items.sort_by(|a, b| a.key.cmp(&b.key));
    items
}

/// One server of a JSON or TOML config (already as JSON).
fn input_of(name: &str, v: &Value) -> Result<McpInput, String> {
    let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
    let url = v
        .get("url")
        .or_else(|| v.get("serverUrl"))
        .or_else(|| v.get("httpUrl"))
        .and_then(Value::as_str);
    let headers = v.get("headers").or_else(|| v.get("http_headers"));
    let transport = match (v.get("command").and_then(Value::as_str), url) {
        (Some(cmd), _) => McpTransportInput::Stdio {
            command: cmd.to_string(),
            args: v
                .get("args")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            env: str_map(v.get("env")),
        },
        (None, Some(url)) if kind == "sse" => McpTransportInput::Sse {
            url: url.to_string(),
            headers: str_map(headers),
        },
        (None, Some(url)) => McpTransportInput::Http {
            url: url.to_string(),
            headers: str_map(headers),
        },
        (None, None) => return Err("it has no command and no url".into()),
    };
    // Header values like `Bearer …` are secrets too.
    let mut transport = transport;
    if let McpTransportInput::Http { headers, .. } | McpTransportInput::Sse { headers, .. } =
        &mut transport
    {
        for h in headers {
            h.secret |= h.key.eq_ignore_ascii_case("authorization");
        }
    }
    Ok(McpInput {
        id: None,
        name: name.to_string(),
        description: String::new(),
        transport,
        default: false,
        auth: Default::default(),
    })
}

/// The MCP servers in the config file at `path` (see the module doc).
/// Each candidate says why it can't be added (`store`: the store's
/// servers, for taken names).
pub fn import_scan(path: &Path, store: &[McpEntry]) -> Result<Vec<McpImportCandidate>, ApiError> {
    let meta = std::fs::metadata(path)
        .map_err(|e| conflict(format!("can't read {}: {e}", path.display())))?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err(conflict(format!(
            "{} is not a config file (at most 4 MiB)",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| conflict(format!("can't read {}: {e}", path.display())))?;
    let is_toml = path.extension().is_some_and(|e| e == "toml");
    let servers: serde_json::Map<String, Value> = if is_toml {
        let doc: toml::Table = text
            .parse()
            .map_err(|e| conflict(format!("{} is not TOML: {e}", path.display())))?;
        let v = serde_json::to_value(doc).map_err(|e| ApiError::internal(e.to_string()))?;
        v.get("mcp_servers")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    } else {
        let v: Value = serde_json::from_str(&text)
            .map_err(|e| conflict(format!("{} is not JSON: {e}", path.display())))?;
        v.get("mcpServers")
            .or_else(|| v.get("servers"))
            .or_else(|| v.get("mcp").and_then(|m| m.get("servers")))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    if servers.is_empty() {
        return Err(conflict(format!(
            "{} lists no MCP servers (mcpServers, or [mcp_servers] in a Codex config.toml)",
            path.display()
        )));
    }
    let from = path.display().to_string();
    Ok(servers
        .iter()
        .map(|(name, v)| match input_of(name, v) {
            Ok(input) => {
                let error = mcp_store::check_input(&McpInput {
                    // Checked with placeholder secrets: they carry values here.
                    ..input.clone()
                })
                .err()
                .map(|e| e.message)
                .or_else(|| {
                    store
                        .iter()
                        .any(|e| e.name == input.name)
                        .then(|| format!("Already installed: {}", input.name))
                });
                McpImportCandidate {
                    from: from.clone(),
                    input,
                    error,
                }
            }
            Err(why) => McpImportCandidate {
                from: from.clone(),
                input: McpInput {
                    name: name.clone(),
                    ..McpInput::default()
                },
                error: Some(format!("{name}: {why}")),
            },
        })
        .collect())
}

// ── Test connection ───────────────────────────────────────────────────────

/// What Test connection found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpTestResult {
    pub ok: bool,
    /// The server's `serverInfo.name` / `version`.
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    /// Its tools (`None`: `tools/list` did not answer).
    pub tools: Option<u32>,
    /// Why it failed.
    pub error: Option<String>,
    /// The server signs in with OAuth (it answered 401 asking for a Bearer
    /// token, or publishes OAuth metadata) and no Authorization header was
    /// given: the user connects it once in the app. `ok` is then true (it
    /// was reached).
    pub oauth: bool,
    /// It refused the request (HTTP 401 or 403) with no OAuth signs: it
    /// needs a key or token in its headers.
    pub needs_key: bool,
}

/// What a remote MCP server asks for when it signs in with OAuth.
pub const OAUTH_NOTE: &str = "Signs in with OAuth: connect it once in the app.";

/// Whether the server at `url`, which answered `status` with
/// `www_authenticate`, signs in with OAuth: a 401 asking for a Bearer
/// token (MCP authorization), or OAuth metadata at its origin: protected
/// resource (RFC 9728) or authorization server (RFC 8414, the 2025-03-26
/// MCP auth revision). Test connection asks only when no Authorization
/// header was sent; a check (`check`) asks either way, and when a token
/// was sent and refused a Bearer challenge counts only with its
/// `resource_metadata`.
fn signs_in_with_oauth(
    agent: &ureq::Agent,
    url: &str,
    status: u16,
    www_authenticate: Option<&str>,
    headers: &HashMap<String, String>,
    check: bool,
) -> bool {
    if status != 401 {
        return false;
    }
    let sent_auth = headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"));
    if !check && sent_auth {
        return false;
    }
    if www_authenticate.is_some_and(|w| {
        let w = w.trim_start().to_ascii_lowercase();
        w.starts_with("bearer") && (!sent_auth || w.contains("resource_metadata"))
    }) {
        return true;
    }
    let Ok(u) = url::Url::parse(url) else {
        return false;
    };
    let path = u.path().trim_end_matches('/');
    let origin = u.origin().ascii_serialization();
    [
        (
            format!("{origin}/.well-known/oauth-protected-resource{path}"),
            "authorization_servers",
        ),
        (
            format!("{origin}/.well-known/oauth-protected-resource"),
            "authorization_servers",
        ),
        (
            format!("{origin}/.well-known/oauth-authorization-server"),
            "authorization_endpoint",
        ),
    ]
    .iter()
    .any(|(m, field)| {
        agent.get(m).call().ok().is_some_and(|mut r| {
            r.status().as_u16() == 200
                && r.body_mut()
                    .read_to_string()
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .is_some_and(|v| v.get(*field).is_some())
        })
    })
}

fn oauth_result() -> McpTestResult {
    McpTestResult {
        ok: true,
        oauth: true,
        ..McpTestResult::default()
    }
}

impl McpTestResult {
    fn failed(e: impl Into<String>) -> Self {
        Self {
            error: Some(e.into()),
            ..Self::default()
        }
    }

    /// The server answered `status` (not 2xx, no OAuth signs).
    fn refused(status: u16) -> Self {
        Self {
            needs_key: matches!(status, 401 | 403),
            ..Self::failed(status_error(status))
        }
    }
}

/// What a check found in a probe's result, and for `unknown` a short
/// plain reason.
pub fn classify(r: &McpTestResult) -> (mcp_store::McpCheckResult, Option<String>) {
    use mcp_store::McpCheckResult as R;
    if r.oauth {
        (R::Oauth, None)
    } else if r.ok {
        (R::None, None)
    } else if r.needs_key {
        (R::Key, None)
    } else {
        let why = r.error.clone().unwrap_or_default();
        let lower = why.to_ascii_lowercase();
        let why = if lower.contains("timeout")
            || lower.contains("timed out")
            || lower.contains("in time")
        {
            "The server did not answer in time.".to_string()
        } else if why.is_empty() {
            "The server could not be checked.".to_string()
        } else {
            why
        };
        (R::Unknown, Some(why))
    }
}

/// The URL and headers a check of stored `entry` sends: its headers with
/// secret values read from `secrets`, never a sign-in's bearer (a server
/// that signs in through the app is probed without one). A local server is
/// refused.
pub fn check_target(
    entry: &McpEntry,
    secrets: &dyn crate::keys::SecretStore,
) -> Result<(String, bool, HashMap<String, String>), String> {
    if matches!(entry.transport, McpTransportSetting::Stdio { .. }) {
        return Err(format!(
            "{} runs inside the sandbox, so there is nothing to check.",
            entry.name
        ));
    }
    let plain = McpEntry {
        auth: mcp_store::McpAuth::None,
        ..entry.clone()
    };
    let cfg = mcp_store::resolve(&plain, secrets, None)?;
    Ok((
        cfg.url.unwrap_or_default(),
        matches!(entry.transport, McpTransportSetting::Sse { .. }),
        cfg.headers,
    ))
}

/// The URL and headers to test for `input` (an edit's secrets that were
/// not retyped come from `stored`, read from `secrets`). A local server is
/// refused: the app never runs one on the host.
pub fn test_target(
    input: &McpInput,
    stored: Option<&McpEntry>,
    secrets: &dyn crate::keys::SecretStore,
) -> Result<(String, bool, HashMap<String, String>), String> {
    let (url, sse, headers) = match &input.transport {
        McpTransportInput::Stdio { .. } => {
            return Err("Test connection is for remote servers only.".into())
        }
        McpTransportInput::Http { url, headers } => (url, false, headers),
        McpTransportInput::Sse { url, headers } => (url, true, headers),
    };
    crate::validation::mcp_url(url).map_err(|m| format!("URL: {m}"))?;
    let mut out = HashMap::new();
    for h in headers {
        let value = match (&h.value, h.secret) {
            (Some(v), _) => v.clone(),
            (None, true) => {
                let id = stored
                    .and_then(|e| match &e.transport {
                        McpTransportSetting::Http { headers, .. }
                        | McpTransportSetting::Sse { headers, .. } => headers
                            .iter()
                            .find(|i| i.key == h.key)
                            .and_then(|i| i.secret_id.clone()),
                        McpTransportSetting::Stdio { .. } => None,
                    })
                    .ok_or_else(|| format!("Type a value for {}", h.key))?;
                secrets
                    .get(&mcp_store::secret_account(&id))
                    .map_err(|e| format!("the secret store can't be read ({e})"))?
                    .ok_or_else(|| format!("Type a value for {}", h.key))?
            }
            (None, false) => String::new(),
        };
        out.insert(h.key.clone(), value);
    }
    Ok((url.clone(), sse, out))
}

fn rpc(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn initialize() -> Value {
    rpc(
        1,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": "nanosandbox-desktop", "version": env!("CARGO_PKG_VERSION")},
        }),
    )
}

fn status_error(status: u16) -> String {
    match status {
        401 | 403 => {
            format!("The server refused the credentials (HTTP {status}). Check the headers.")
        }
        404 | 405 => format!("This URL is not an MCP endpoint (HTTP {status})."),
        _ => format!("The server answered HTTP {status}."),
    }
}

/// The JSON-RPC message with `id` in a response body: plain JSON, or the
/// `data:` lines of an event stream.
fn message_with_id(body: &str, content_type: &str, id: u64) -> Option<Value> {
    let pick = |v: Value| -> Option<Value> {
        match v {
            Value::Array(a) => a.into_iter().find(|m| m.get("id") == Some(&json!(id))),
            m if m.get("id") == Some(&json!(id)) => Some(m),
            _ => None,
        }
    };
    if content_type.contains("text/event-stream") {
        let mut data = String::new();
        for line in body.lines().chain(std::iter::once("")) {
            if let Some(d) = line.strip_prefix("data:") {
                data.push_str(d.trim_start());
            } else if line.is_empty() && !data.is_empty() {
                if let Some(m) = serde_json::from_str(&data).ok().and_then(pick) {
                    return Some(m);
                }
                data.clear();
            }
        }
        None
    } else {
        serde_json::from_str(body).ok().and_then(pick)
    }
}

fn read_result(m: &Value) -> Result<&Value, String> {
    if let Some(e) = m.get("error") {
        return Err(format!(
            "The server answered with an error: {}",
            e.get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
        ));
    }
    m.get("result")
        .ok_or_else(|| "The server's answer has no result.".to_string())
}

fn info_of(result: &Value, out: &mut McpTestResult) {
    out.server_name = result
        .pointer("/serverInfo/name")
        .and_then(Value::as_str)
        .map(str::to_string);
    out.server_version = result
        .pointer("/serverInfo/version")
        .and_then(Value::as_str)
        .map(str::to_string);
}

fn count_tools(result: &Value) -> Option<u32> {
    result
        .get("tools")
        .and_then(Value::as_array)
        .map(|a| u32::try_from(a.len()).unwrap_or(u32::MAX))
}

/// Test a remote server (see the module doc); never an error: the result
/// says what went wrong.
pub fn test_remote(url: &str, sse: bool, headers: &HashMap<String, String>) -> McpTestResult {
    probe(url, sse, headers, TEST_TIMEOUT, false)
}

/// [`test_remote`] within `timeout`; `check`: a saved check's probe (OAuth
/// signs count even when a token was sent, see [`signs_in_with_oauth`]).
pub fn probe(
    url: &str,
    sse: bool,
    headers: &HashMap<String, String>,
    timeout: Duration,
    check: bool,
) -> McpTestResult {
    if sse {
        test_sse(url, headers, timeout, check)
    } else {
        test_http(url, headers, timeout, check)
    }
}

/// What a POST to an MCP endpoint answered.
struct Reply {
    status: u16,
    content_type: String,
    /// `Mcp-Session-Id`.
    session: Option<String>,
    body: String,
    /// `WWW-Authenticate`.
    www_authenticate: Option<String>,
}

fn post(
    agent: &ureq::Agent,
    url: &str,
    headers: &HashMap<String, String>,
    session: Option<&str>,
    body: &Value,
) -> Result<Reply, String> {
    let mut req = agent
        .post(url)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .header("MCP-Protocol-Version", PROTOCOL_VERSION);
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if let Some(s) = session {
        req = req.header("Mcp-Session-Id", s);
    }
    let mut resp = req
        .send(body.to_string())
        .map_err(|e| format!("Can't reach {url}: {e}"))?;
    let status = resp.status().as_u16();
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let ctype = header("content-type").unwrap_or_default();
    let session = header("mcp-session-id");
    let www = header("www-authenticate");
    let text = resp
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .unwrap_or_default();
    Ok(Reply {
        status,
        content_type: ctype,
        session,
        body: text,
        www_authenticate: www,
    })
}

fn test_http(
    url: &str,
    headers: &HashMap<String, String>,
    timeout: Duration,
    check: bool,
) -> McpTestResult {
    let agent = http_agent(timeout);
    let first = match post(&agent, url, headers, None, &initialize()) {
        Ok(r) => r,
        Err(e) => return McpTestResult::failed(e),
    };
    let status = first.status;
    if signs_in_with_oauth(
        &agent,
        url,
        status,
        first.www_authenticate.as_deref(),
        headers,
        check,
    ) {
        return oauth_result();
    }
    if !(200..300).contains(&status) {
        return McpTestResult::refused(status);
    }
    let Some(msg) = message_with_id(&first.body, &first.content_type, 1) else {
        return McpTestResult::failed(
            "The URL answered, but not as an MCP server (no initialize result).",
        );
    };
    let mut out = McpTestResult::default();
    match read_result(&msg) {
        Ok(r) => info_of(r, &mut out),
        Err(e) => return McpTestResult::failed(e),
    }
    out.ok = true;
    let s = first.session.as_deref();
    let _ = post(
        &agent,
        url,
        headers,
        s,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    if let Ok(r) = post(&agent, url, headers, s, &rpc(2, "tools/list", json!({}))) {
        if !(200..300).contains(&r.status) {
            return out;
        }
        out.tools = message_with_id(&r.body, &r.content_type, 2)
            .as_ref()
            .and_then(|m| read_result(m).ok())
            .and_then(count_tools);
    }
    out
}

/// Read server-sent events from `reader` into `tx` as (event, data).
fn sse_reader(reader: impl std::io::Read, tx: std::sync::mpsc::Sender<(String, String)>) {
    let mut event = String::from("message");
    let mut data = String::new();
    for line in std::io::BufReader::new(reader).lines() {
        let Ok(line) = line else { return };
        if line.is_empty() {
            if !data.is_empty() && tx.send((event.clone(), data.clone())).is_err() {
                return;
            }
            event = "message".into();
            data.clear();
        } else if let Some(e) = line.strip_prefix("event:") {
            event = e.trim().to_string();
        } else if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.trim_start());
        }
    }
}

fn test_sse(
    url: &str,
    headers: &HashMap<String, String>,
    timeout: Duration,
    check: bool,
) -> McpTestResult {
    let deadline = Instant::now() + timeout;
    let agent = http_agent(timeout);
    let mut req = agent.get(url).header("Accept", "text/event-stream");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(e) => return McpTestResult::failed(format!("Can't reach {url}: {e}")),
    };
    let status = resp.status().as_u16();
    let www = resp
        .headers()
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if signs_in_with_oauth(&agent, url, status, www.as_deref(), headers, check) {
        return oauth_result();
    }
    if !(200..300).contains(&status) {
        return McpTestResult::refused(status);
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = resp.into_body().into_reader();
    std::thread::spawn(move || sse_reader(reader, tx));
    let next = |want: &dyn Fn(&str, &str) -> bool| -> Option<(String, String)> {
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            match rx.recv_timeout(left) {
                Ok((e, d)) if want(&e, &d) => return Some((e, d)),
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
    };
    let Some((_, endpoint)) = next(&|e, _| e == "endpoint") else {
        return McpTestResult::failed(
            "The URL answered, but not as an MCP SSE server (no endpoint event).",
        );
    };
    let post_url = match url::Url::parse(url).and_then(|u| u.join(endpoint.trim())) {
        Ok(u) => u.to_string(),
        Err(e) => return McpTestResult::failed(format!("The server's endpoint is not a URL: {e}")),
    };
    let by_id = |id: u64| {
        move |_: &str, d: &str| {
            serde_json::from_str::<Value>(d)
                .ok()
                .is_some_and(|m| m.get("id") == Some(&json!(id)))
        }
    };
    match post(&agent, &post_url, headers, None, &initialize()) {
        Ok(r) if (200..300).contains(&r.status) => {}
        Ok(r) => return McpTestResult::refused(r.status),
        Err(e) => return McpTestResult::failed(e),
    }
    let Some((_, data)) = next(&by_id(1)) else {
        return McpTestResult::failed("The server did not answer initialize in time.");
    };
    let msg: Value = serde_json::from_str(&data).unwrap_or_default();
    let mut out = McpTestResult::default();
    match read_result(&msg) {
        Ok(r) => info_of(r, &mut out),
        Err(e) => return McpTestResult::failed(e),
    }
    out.ok = true;
    let _ = post(
        &agent,
        &post_url,
        headers,
        None,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    if post(
        &agent,
        &post_url,
        headers,
        None,
        &rpc(2, "tools/list", json!({})),
    )
    .is_ok()
    {
        out.tools = next(&by_id(2))
            .and_then(|(_, d)| serde_json::from_str::<Value>(&d).ok())
            .as_ref()
            .and_then(|m| read_result(m).ok().and_then(count_tools));
    }
    out
}

#[cfg(test)]
#[path = "mcp_catalog_tests.rs"]
pub(crate) mod tests;
