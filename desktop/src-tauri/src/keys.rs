//! Provider API keys: where agent creation finds them, and the Settings
//! page's view of that (names and sources only).
//!
//! A key's value is looked up, in order, in the app's own environment, the
//! environment imported from the login shell (opt-in, [`import_login_shell`])
//! and the app's own encrypted secret store ([`crate::vault`], account = the
//! key name). A sandbox's own env file and
//! `--use-env` picks come before all of these (`new_agent::agent_env`).
//!
//! The Settings page lists [`COMMON_KEYS`], every other catalog key that
//! has a value, and the keys the user added ([`CustomKey`], names and agents
//! in `settings.json`); every catalog key stays usable by agents whether it
//! is listed or not.
//!
//! Values stay in this process: no DTO carries one, nothing logs one, and
//! the app writes one only into the encrypted store. The same store also
//! holds the secret environment variables ([`crate::env_vars`]). It sits
//! behind [`SecretStore`]; tests use [`MemoryStore`] or a vault in a temp
//! dir, never the real one.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::settings_store::{CustomKey, SettingsStore};

/// How long the login shell may take to print its environment.
pub const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(3);

// ── Secure store ──────────────────────────────────────────────────────────

/// Where secret values live, as the resolver needs it: the app's own
/// encrypted store ([`crate::vault::VaultStore`]) in the app, [`MemoryStore`]
/// in tests. Errors are messages that never contain a value.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// `true` when there was an entry to remove.
    fn remove(&self, key: &str) -> Result<bool, String>;
    /// What the Settings page calls it ("encrypted secret store").
    fn label(&self) -> &'static str;
    /// Which of `keys` hold a non-empty value (one read for many).
    fn present(&self, keys: &[String]) -> Result<HashSet<String>, String> {
        let mut out = HashSet::new();
        for key in keys {
            if self.get(key)?.is_some_and(|v| !v.is_empty()) {
                out.insert(key.clone());
            }
        }
        Ok(out)
    }
}

impl<T: SecretStore + ?Sized> SecretStore for std::sync::Arc<T> {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        (**self).get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        (**self).set(key, value)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        (**self).remove(key)
    }
    fn label(&self) -> &'static str {
        (**self).label()
    }
    fn present(&self, keys: &[String]) -> Result<HashSet<String>, String> {
        (**self).present(keys)
    }
}

/// An in-memory store: every test's secret store.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl MemoryStore {
    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.map().get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.map().insert(key.to_string(), value.to_string());
        Ok(())
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        Ok(self.map().remove(key).is_some())
    }
    fn label(&self) -> &'static str {
        "test store"
    }
}

// ── Known names ───────────────────────────────────────────────────────────

/// Every provider key name the catalog knows, with the agents that accept it
/// (`/add` order).
pub fn known_keys() -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for &agent in nanosb_commands::SUPPORTED_AGENTS {
        for key in sandbox::providers::accepted_keys(agent) {
            out.entry(key).or_default().push(agent.to_string());
        }
    }
    out
}

/// The provider keys most agents and providers use: always listed in
/// Settings, set or not. Every one is a catalog key (tested).
pub const COMMON_KEYS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "CURSOR_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "OPENROUTER_API_KEY",
    "OPENCODE_API_KEY",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AZURE_OPENAI_API_KEY",
    "GROQ_API_KEY",
    "DEEPSEEK_API_KEY",
    "XAI_API_KEY",
    "MISTRAL_API_KEY",
];

/// Names a non-catalog key may not take (the variables a sandbox or the
/// runtime relies on); `*` = the prefix.
pub const RESERVED_NAMES: &[&str] = &[
    "PATH", "HOME", "USER", "SHELL", "TERM", "LANG", "PWD", "TMPDIR", "LD_*", "DYLD_*", "NANOSB_*",
    "KRUN_*",
];

/// A name the user may add: any catalog key, or `^[A-Z_][A-Z0-9_]{1,63}$`
/// that is not reserved ([`RESERVED_NAMES`]).
pub fn check_added_name(name: &str) -> Result<(), String> {
    if known_keys().contains_key(name) {
        return Ok(());
    }
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_');
    let rest_ok = chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if !(first_ok && rest_ok && (2..=64).contains(&name.len())) {
        return Err(format!(
            "'{name}' is not a valid key name: use 2–64 capital letters, digits and _, not starting with a digit"
        ));
    }
    let reserved = RESERVED_NAMES.iter().any(|r| match r.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *r,
    });
    if reserved {
        return Err(format!(
            "{name} is reserved for the sandbox or the runtime; choose another name"
        ));
    }
    Ok(())
}

// ── Resolver ──────────────────────────────────────────────────────────────

/// Where a key's value comes from (the first source that has it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum KeySource {
    /// The environment the app was started with.
    Environment,
    /// Imported from the login shell at launch.
    LoginShell,
    /// The app's encrypted secret store.
    Stored,
    Missing,
}

/// The last login-shell import (names only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LoginShellStatus {
    /// An import ran since launch (or since it was turned on).
    pub ran: bool,
    /// The key names it imported.
    pub imported: Vec<String>,
    /// Why it failed, when it did.
    pub error: Option<String>,
}

type EnvLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// One log line for secret-store reads that failed in a request (names only).
fn log_failures(failed: &[String]) {
    if !failed.is_empty() {
        eprintln!(
            "nanosb-desktop: could not read from the secret store: {}",
            failed.join(", ")
        );
    }
}

/// [`KeyResolver::lookup`]: values for one request, memoized.
pub struct KeyLookup<'a> {
    resolver: &'a KeyResolver,
    cache: RefCell<HashMap<String, Option<String>>>,
    failed: RefCell<Vec<String>>,
}

impl KeyLookup<'_> {
    /// The value agent creation uses for `key`. Stays in Rust.
    pub fn value(&self, key: &str) -> Option<String> {
        if let Some(v) = self.cache.borrow().get(key) {
            return v.clone();
        }
        let r = self.resolver;
        let v = (r.env)(key).or_else(|| r.shell(key)).or_else(|| {
            r.is_known(key)
                .then(|| r.stored(key, &mut self.failed.borrow_mut()))
                .flatten()
        });
        self.cache.borrow_mut().insert(key.to_string(), v.clone());
        v
    }
}

impl Drop for KeyLookup<'_> {
    fn drop(&mut self) {
        log_failures(&self.failed.borrow());
    }
}

/// [`KeyResolver::status`]: key sources for one request.
pub struct KeyStatus<'a> {
    resolver: &'a KeyResolver,
    /// Known and added key names the secret store holds (one read).
    stored: HashSet<String>,
}

impl KeyStatus<'_> {
    /// Where agent creation would find `key`.
    pub fn source(&self, key: &str) -> KeySource {
        if (self.resolver.env)(key).is_some() {
            KeySource::Environment
        } else if self.resolver.shell(key).is_some() {
            KeySource::LoginShell
        } else if self.stored.contains(key) {
            KeySource::Stored
        } else {
            KeySource::Missing
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.source(key) != KeySource::Missing
    }

    /// Whether the secret store holds `key` (whatever comes first).
    pub fn stored(&self, key: &str) -> bool {
        self.stored.contains(key)
    }
}

/// Resolves provider keys for agent creation and reports their sources.
pub struct KeyResolver {
    env: EnvLookup,
    login_shell: RwLock<HashMap<String, String>>,
    login_status: Mutex<LoginShellStatus>,
    store: Box<dyn SecretStore>,
    /// The keys the user added (`settings.json` `keys.custom`).
    custom: RwLock<Vec<CustomKey>>,
}

/// The app's own environment (empty values count as unset).
pub fn process_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

impl KeyResolver {
    pub fn new(env: EnvLookup, store: Box<dyn SecretStore>) -> Self {
        Self {
            env,
            login_shell: RwLock::new(HashMap::new()),
            login_status: Mutex::new(LoginShellStatus::default()),
            store,
            custom: RwLock::new(Vec::new()),
        }
    }

    /// The keys the user added (from `settings.json`).
    pub fn custom(&self) -> Vec<CustomKey> {
        self.custom
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Follow `settings.json`'s `keys.custom` (at launch and after a change).
    pub fn set_custom(&self, custom: Vec<CustomKey>) {
        *self.custom.write().unwrap_or_else(|p| p.into_inner()) = custom;
    }

    /// Every name the app resolves: the catalog's and the added ones.
    pub fn names(&self) -> BTreeSet<String> {
        let mut names: BTreeSet<String> = known_keys().into_keys().collect();
        names.extend(self.custom().into_iter().map(|k| k.name));
        names
    }

    /// A catalog key or one the user added.
    pub fn is_known(&self, key: &str) -> bool {
        known_keys().contains_key(key) || self.is_added(key)
    }

    /// The user added `key` (it has an entry in `keys.custom`).
    pub fn is_added(&self, key: &str) -> bool {
        self.custom
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .any(|k| k.name == key)
    }

    fn check_known(&self, key: &str) -> Result<(), String> {
        if self.is_known(key) {
            Ok(())
        } else {
            Err(format!("{key} is not a provider key the catalog knows"))
        }
    }

    fn shell(&self, key: &str) -> Option<String> {
        self.login_shell
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .cloned()
    }

    /// One secret-store read; a failure is recorded (by name) for one log line.
    fn stored(&self, key: &str, failed: &mut Vec<String>) -> Option<String> {
        match self.store.get(key) {
            Ok(v) => v.filter(|v| !v.is_empty()),
            Err(_) => {
                failed.push(key.to_string());
                None
            }
        }
    }

    /// Value lookups for one request (agent creation): app env → login
    /// shell → secret store, each key read from the store at most once.
    pub fn lookup(&self) -> KeyLookup<'_> {
        KeyLookup {
            resolver: self,
            cache: RefCell::new(HashMap::new()),
            failed: RefCell::new(Vec::new()),
        }
    }

    /// Where every key comes from, for one request: the secret store is
    /// read once, up front, for every known or added key name, and every
    /// status question is answered from that snapshot. A store that cannot
    /// be read counts as holding nothing here (logged; Settings shows the
    /// problem and its Reset) — writes still fail, so nothing is lost.
    pub fn status(&self) -> KeyStatus<'_> {
        let names: Vec<String> = self.names().into_iter().collect();
        let stored = match self.store.present(&names) {
            Ok(stored) => stored,
            Err(e) => {
                eprintln!("nanosb-desktop: could not read the secret store: {e}");
                HashSet::new()
            }
        };
        KeyStatus {
            resolver: self,
            stored,
        }
    }

    /// Why the secret store can't be read now (`None` when it can).
    pub fn store_problem(&self) -> Option<String> {
        let names: Vec<String> = self.names().into_iter().collect();
        self.store.present(&names).err()
    }

    pub fn store_label(&self) -> &'static str {
        self.store.label()
    }

    /// The secure store itself, for the other secrets the app keeps there
    /// (environment variables, [`crate::env_vars`]).
    pub fn secrets(&self) -> &dyn SecretStore {
        self.store.as_ref()
    }

    /// Save `value` for a known or added key name in the secret store.
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.check_known(key)?;
        check_value(key, value)?;
        self.store.set(key, value)
    }

    /// Copy the value the app currently resolves from the environment or
    /// the login shell into the secret store (the value never leaves Rust).
    pub fn save_to_store(&self, key: &str) -> Result<(), String> {
        self.check_known(key)?;
        let value = (self.env)(key)
            .or_else(|| self.shell(key))
            .ok_or_else(|| format!("{key} is not in the app's environment or login shell"))?;
        self.store.set(key, &value)
    }

    pub fn remove(&self, key: &str) -> Result<bool, String> {
        self.check_known(key)?;
        self.store.remove(key)
    }

    /// Replace the imported login-shell environment (empty = forget it).
    pub fn set_login_shell(&self, imported: Result<HashMap<String, String>, String>, ran: bool) {
        let mut status = LoginShellStatus {
            ran,
            ..LoginShellStatus::default()
        };
        let vars = match imported {
            Ok(vars) => {
                let mut names: Vec<String> = vars.keys().cloned().collect();
                names.sort();
                status.imported = names;
                vars
            }
            Err(e) => {
                status.error = Some(e);
                HashMap::new()
            }
        };
        *self.login_shell.write().unwrap_or_else(|p| p.into_inner()) = vars;
        *self.login_status.lock().unwrap_or_else(|p| p.into_inner()) = status;
    }

    pub fn login_status(&self) -> LoginShellStatus {
        self.login_status
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// A value the secret store may hold: not blank, one line. The message names
/// the key, never the value.
fn check_value(key: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        return Err(format!("the value for {key} is empty"));
    }
    if value.contains(['\n', '\r', '\0']) {
        return Err(format!("the value for {key} must be a single line"));
    }
    // The Value field's rule (validation.ts `secretValue`): at most 32 KiB.
    crate::validation::secret_value(value).map_err(|m| format!("Value for {key}: {m}"))
}

fn conflict(msg: String) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Add a provider key (Settings → Add key): record its name and agents in
/// `settings.json` and, when `value` is given, store the value in the
/// secret store. A catalog key passes to the agents that accept it (`agents` is
/// ignored); another name passes to `agents` (empty = every agent). A name
/// that is already listed (common, added, or a catalog key that has a value)
/// is refused. The `keys.custom` change is one read-modify-write under the
/// settings lock.
pub fn add_key(
    resolver: &KeyResolver,
    settings: &SettingsStore,
    name: &str,
    agents: &[String],
    value: Option<&str>,
) -> Result<(), ApiError> {
    let name = name.trim();
    check_added_name(name).map_err(conflict)?;
    let catalog = known_keys();
    let listed_with_value = catalog.contains_key(name) && resolver.lookup().value(name).is_some();
    let already = || {
        conflict(format!(
            "{name} is already in the list; use its Set key or Edit"
        ))
    };
    if COMMON_KEYS.contains(&name) || listed_with_value {
        return Err(already());
    }
    let agents: Vec<String> = match catalog.get(name) {
        Some(accepting) => accepting.clone(),
        None => {
            if let Some(bad) = agents
                .iter()
                .find(|a| !nanosb_commands::SUPPORTED_AGENTS.contains(&a.as_str()))
            {
                return Err(conflict(format!("'{bad}' is not a known agent")));
            }
            nanosb_commands::SUPPORTED_AGENTS
                .iter()
                .filter(|a| agents.iter().any(|x| x == *a))
                .map(|a| a.to_string())
                .collect()
        }
    };
    let value = value.filter(|v| !v.is_empty());
    if let Some(v) = value {
        check_value(name, v).map_err(conflict)?;
    }
    let next = settings.update_with(|cur| {
        if cur.keys.custom.iter().any(|k| k.name == name) {
            return Err(already());
        }
        let mut custom = cur.keys.custom.clone();
        custom.push(CustomKey {
            name: name.to_string(),
            agents,
            ..CustomKey::default()
        });
        Ok(serde_json::json!({ "keys": { "custom": custom } }))
    })?;
    resolver.set_custom(next.keys.custom);
    if let Some(v) = value {
        resolver.store.set(name, v).map_err(|e| {
            conflict(format!(
                "{name} was added, but its value was not saved: {e}"
            ))
        })?;
    }
    Ok(())
}

/// Delete a provider key (Settings → Delete / Remove): for an added key its
/// entry in `settings.json` goes first (a read-only file fails before the
/// value is touched), then its stored value; any other key loses its
/// stored value only (`NotFound` when there was none).
pub fn delete_key(
    resolver: &KeyResolver,
    settings: &SettingsStore,
    name: &str,
) -> Result<(), ApiError> {
    resolver.check_known(name).map_err(conflict)?;
    if !resolver.is_added(name) {
        if !resolver.store.remove(name).map_err(conflict)? {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("{name} is not in the secret store"),
            ));
        }
        return Ok(());
    }
    let next = settings.update_with(|cur| {
        let custom: Vec<CustomKey> = cur
            .keys
            .custom
            .iter()
            .filter(|k| k.name != name)
            .cloned()
            .collect();
        Ok(serde_json::json!({ "keys": { "custom": custom } }))
    })?;
    resolver.set_custom(next.keys.custom);
    resolver.store.remove(name).map_err(|e| {
        conflict(format!(
            "{name} was removed from the list, but its stored value was not: {e}"
        ))
    })?;
    Ok(())
}

// ── DTOs (names and sources only) ─────────────────────────────────────────

/// One row of the Settings page's Keys table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderKeyRow {
    pub key: String,
    /// Agents (`/add` names) that accept it; for an added key, the agents it
    /// is passed to (empty = every agent).
    pub used_by: Vec<String>,
    pub source: KeySource,
    /// The secret store holds it (it may still come from an earlier source).
    pub stored: bool,
    /// The user added it (Add key): it can be deleted from the list.
    pub added: bool,
}

/// A catalog key name and the agents that accept it (Add key's suggestions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct CatalogKey {
    pub key: String,
    pub used_by: Vec<String>,
}

/// The Provider keys page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderKeys {
    pub rows: Vec<ProviderKeyRow>,
    /// Every key name the catalog knows (names only), sorted.
    pub catalog: Vec<CatalogKey>,
    /// The agents an added key can be passed to (`/add` names).
    pub agents: Vec<String>,
    /// What the store is called ("encrypted secret store").
    pub store: String,
    pub import_login_shell: bool,
    pub login_shell: LoginShellStatus,
}

/// The listed keys' rows, sorted by name: [`COMMON_KEYS`], every catalog key
/// that has a value from any source, and the added keys.
pub fn overview(resolver: &KeyResolver, import_login_shell: bool) -> ProviderKeys {
    let status = resolver.status();
    let catalog = known_keys();
    let custom = resolver.custom();
    let mut rows: BTreeMap<String, ProviderKeyRow> = BTreeMap::new();
    let row = |key: &str, used_by: Vec<String>, added: bool| ProviderKeyRow {
        key: key.to_string(),
        used_by,
        source: status.source(key),
        stored: status.stored(key),
        added,
    };
    for (key, used_by) in &catalog {
        if COMMON_KEYS.contains(&key.as_str()) || status.has(key) {
            rows.insert(key.clone(), row(key, used_by.clone(), false));
        }
    }
    for k in &custom {
        let used_by = catalog
            .get(&k.name)
            .cloned()
            .unwrap_or_else(|| k.agents.clone());
        rows.insert(k.name.clone(), row(&k.name, used_by, true));
    }
    ProviderKeys {
        rows: rows.into_values().collect(),
        catalog: catalog
            .into_iter()
            .map(|(key, used_by)| CatalogKey { key, used_by })
            .collect(),
        agents: nanosb_commands::SUPPORTED_AGENTS
            .iter()
            .map(|a| a.to_string())
            .collect(),
        store: resolver.store_label().to_string(),
        import_login_shell,
        login_shell: resolver.login_status(),
    }
}

// ── Login-shell import ────────────────────────────────────────────────────

/// Runs something that prints `env -0` output, within a timeout.
pub trait ShellRunner {
    fn run(&self, timeout: Duration) -> Result<Vec<u8>, String>;
}

/// `$SHELL -l -c '<marker>; env -0'` (stdin closed, stderr discarded, own
/// process group).
pub struct LoginShell {
    pub shell: String,
}

impl LoginShell {
    /// The user's login shell (`$SHELL`, else `/bin/sh`).
    pub fn from_env() -> Self {
        Self {
            shell: std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into()),
        }
    }
}

#[cfg(unix)]
impl ShellRunner for LoginShell {
    fn run(&self, timeout: Duration) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new(&self.shell);
        cmd.args(["-l", "-c", LOGIN_SHELL_SCRIPT]);
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        run_with_timeout(cmd, timeout)
    }
}

/// Windows: a GUI app gets the user's full environment from Explorer (no
/// login shell holds more), so the "login shell" output is this process's
/// own environment, in the same `marker; env -0` form.
#[cfg(windows)]
impl ShellRunner for LoginShell {
    fn run(&self, _timeout: Duration) -> Result<Vec<u8>, String> {
        Ok(process_env0(std::env::vars_os()))
    }
}

/// `vars` as the login shell prints them: [`ENV_MARKER`], then
/// `NAME=value\0` for each (names or values that are not UTF-8 skipped).
pub fn process_env0(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<u8> {
    let mut out = ENV_MARKER.to_vec();
    for (k, v) in vars {
        if let (Some(k), Some(v)) = (k.to_str(), v.to_str()) {
            out.extend_from_slice(k.as_bytes());
            out.push(b'=');
            out.extend_from_slice(v.as_bytes());
            out.push(0);
        }
    }
    out
}

/// Printed before `env -0` so whatever the profile prints first is ignored.
pub const ENV_MARKER: &[u8] = b"\0NSB_ENV_START\0";
/// What the login shell runs: the marker, then the environment.
pub const LOGIN_SHELL_SCRIPT: &str = "printf '\\0NSB_ENV_START\\0'; env -0";
/// The most output the import reads from the shell.
pub const MAX_SHELL_OUTPUT: u64 = 1 << 20;

/// Kill every process in group `pgid` (the shell and anything its profile
/// started); a group that is already gone is fine.
#[cfg(unix)]
fn kill_group(pgid: u32) {
    if let Ok(pgid) = libc::pid_t::try_from(pgid) {
        // SAFETY: plain syscall; a negative pid addresses the process group.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

/// Run `cmd` in its own process group, collect at most [`MAX_SHELL_OUTPUT`]
/// bytes of stdout, and give up at `timeout` — counting both the command
/// and its output closing (a background child the profile started may keep
/// stdout open after the shell exits). On timeout, an oversized output, or
/// once the output is read, the whole group is killed.
///
/// Windows: no console window, and the command is put in a kill-on-close
/// Job Object (`nanosb_platform::process::own_child`) in place of the
/// process group: whatever it started dies with the job, on a timeout, an
/// error or once the output is read.
pub fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    let shown = cmd.get_program().to_string_lossy().into_owned();
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    nanosb_platform::process::command_no_window(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not start {shown}: {e}"))?;
    #[cfg(unix)]
    let pgid = child.id();
    // Dropped (every process in it killed) when this function returns.
    #[cfg(windows)]
    let job = match nanosb_platform::process::own_child(&child) {
        Ok(job) => job,
        Err(e) => {
            child.kill().ok();
            child.wait().ok();
            return Err(format!("could not start {shown}: {e}"));
        }
    };
    let fail = |child: &mut std::process::Child, msg: String| {
        #[cfg(unix)]
        kill_group(pgid);
        #[cfg(windows)]
        child.kill().ok();
        child.wait().ok();
        Err(msg)
    };
    let Some(stdout) = child.stdout.take() else {
        return fail(&mut child, format!("{shown} has no stdout"));
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("login-shell-read".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let res = stdout
                .take(MAX_SHELL_OUTPUT + 1)
                .read_to_end(&mut buf)
                .map(|_| buf);
            // The receiver may have given up already.
            tx.send(res).ok();
        });
    if let Err(e) = spawned {
        return fail(&mut child, format!("could not read {shown}'s output: {e}"));
    }
    let deadline = Instant::now() + timeout;
    let too_much = || format!("{shown} printed more than {} KiB", MAX_SHELL_OUTPUT / 1024);
    let timed_out = || format!("{shown} did not finish within {} s", timeout.as_secs_f32());
    // What the reader read, once it is done: at the end of the output, or as soon as
    // there is too much, whatever the command still does.
    let mut read = None;
    let status = loop {
        read = read.or_else(|| rx.try_recv().ok());
        if matches!(&read, Some(Ok(out)) if out.len() as u64 > MAX_SHELL_OUTPUT) {
            return fail(&mut child, too_much());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => return fail(&mut child, timed_out()),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return fail(&mut child, format!("waiting for {shown}: {e}")),
        }
    };
    let left = deadline.saturating_duration_since(Instant::now());
    let out = match read.map_or_else(|| rx.recv_timeout(left), Ok) {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return fail(&mut child, format!("reading {shown}'s output: {e}")),
        Err(_) => {
            return fail(
                &mut child,
                format!(
                    "{} (a process it started kept its output open)",
                    timed_out()
                ),
            )
        }
    };
    // Nothing the profile left running outlives the import.
    #[cfg(unix)]
    kill_group(pgid);
    #[cfg(windows)]
    drop(job);
    if out.len() as u64 > MAX_SHELL_OUTPUT {
        return Err(too_much());
    }
    if !status.success() {
        return Err(format!("{shown} exited with {status}"));
    }
    Ok(out)
}

/// `NAME=value\0…` → only the `known` names with non-empty values.
pub fn parse_env0(bytes: &[u8], known: &BTreeSet<String>) -> HashMap<String, String> {
    bytes
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let text = std::str::from_utf8(entry).ok()?;
            let (name, value) = text.split_once('=')?;
            (known.contains(name) && !value.is_empty())
                .then(|| (name.to_string(), value.to_string()))
        })
        .collect()
}

/// Run the login shell once and keep only the `known` key names (the
/// catalog's and the added ones, [`KeyResolver::names`]) printed after
/// [`ENV_MARKER`].
pub fn import_login_shell(
    runner: &dyn ShellRunner,
    timeout: Duration,
    known: &BTreeSet<String>,
) -> Result<HashMap<String, String>, String> {
    let out = runner.run(timeout)?;
    let Some(at) = out.windows(ENV_MARKER.len()).position(|w| w == ENV_MARKER) else {
        return Err("the login shell did not print its environment".into());
    };
    let env = &out[at + ENV_MARKER.len()..];
    if !env.contains(&0) && !env.is_empty() {
        return Err("the login shell's env does not support -0".into());
    }
    Ok(parse_env0(env, known))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
