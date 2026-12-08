//! Provider API keys: where agent creation finds them, and the Settings
//! page's view of that (names and sources only).
//!
//! A key's value is looked up, in order, in the app's own environment, the
//! environment imported from the login shell (opt-in, [`import_login_shell`])
//! and the OS secure store (macOS Keychain / Linux Secret Service, service
//! [`KEYCHAIN_SERVICE`], account = the key name). A sandbox's own env file and
//! `--use-env` picks come before all of these (`new_agent::agent_env`).
//!
//! Values stay in this process: no DTO carries one, nothing logs one, and
//! the app never writes one to a file. The secure store sits behind
//! [`SecretStore`]; tests use [`MemoryStore`], never the real keychain.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

/// The keychain service name every provider key is saved under.
pub const KEYCHAIN_SERVICE: &str = "ai.nanosandbox.desktop";
/// How long the login shell may take to print its environment.
pub const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(3);

// ── Secure store ──────────────────────────────────────────────────────────

/// The OS secure store, as the resolver needs it. Errors are messages that
/// never contain a value.
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, String>;
    fn set(&self, key: &str, value: &str) -> Result<(), String>;
    /// `true` when there was an entry to remove.
    fn remove(&self, key: &str) -> Result<bool, String>;
    /// What the Settings page calls it ("macOS Keychain").
    fn label(&self) -> &'static str;
}

/// The real store (`keyring`): macOS Keychain or Linux Secret Service.
pub struct KeyringStore(());

impl KeyringStore {
    /// The app's store. Tests must use [`MemoryStore`]: constructing this in
    /// a test build panics, so no test can reach the real keychain. (No
    /// `Default`: building one must be this explicit call.)
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        #[cfg(test)]
        panic!("tests must not touch the real keychain: use keys::MemoryStore");
        #[cfg(not(test))]
        Self(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, key).map_err(|e| format!("keychain entry {key}: {e}"))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        match Self::entry(key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("keychain read {key}: {e}")),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        Self::entry(key)?
            .set_password(value)
            .map_err(|e| format!("keychain write {key}: {e}"))
    }

    fn remove(&self, key: &str) -> Result<bool, String> {
        match Self::entry(key)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(format!("keychain remove {key}: {e}")),
        }
    }

    fn label(&self) -> &'static str {
        if cfg!(target_os = "macos") {
            "macOS Keychain"
        } else {
            "Secret Service"
        }
    }
}

/// An in-memory store: every test's keychain.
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
        "test keychain"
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

// ── Resolver ──────────────────────────────────────────────────────────────

/// Where a key's value comes from (the first source that has it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum KeySource {
    /// The environment the app was started with.
    Environment,
    /// Imported from the login shell at launch.
    LoginShell,
    /// The OS secure store.
    Keychain,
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

/// One log line for keychain reads that failed in a request (names only).
fn log_failures(failed: &[String]) {
    if !failed.is_empty() {
        eprintln!(
            "nanosb-desktop: could not read from the keychain: {}",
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
            known_keys()
                .contains_key(key)
                .then(|| r.keychain(key, &mut self.failed.borrow_mut()))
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
    /// Known key names the keychain holds (read once each).
    keychain: HashSet<String>,
}

impl KeyStatus<'_> {
    /// Where agent creation would find `key`.
    pub fn source(&self, key: &str) -> KeySource {
        if (self.resolver.env)(key).is_some() {
            KeySource::Environment
        } else if self.resolver.shell(key).is_some() {
            KeySource::LoginShell
        } else if self.keychain.contains(key) {
            KeySource::Keychain
        } else {
            KeySource::Missing
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.source(key) != KeySource::Missing
    }

    /// Whether the keychain holds `key` (whatever comes first).
    pub fn in_keychain(&self, key: &str) -> bool {
        self.keychain.contains(key)
    }
}

/// Resolves provider keys for agent creation and reports their sources.
pub struct KeyResolver {
    env: EnvLookup,
    login_shell: RwLock<HashMap<String, String>>,
    login_status: Mutex<LoginShellStatus>,
    store: Box<dyn SecretStore>,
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
        }
    }

    fn shell(&self, key: &str) -> Option<String> {
        self.login_shell
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(key)
            .cloned()
    }

    /// One keychain read; a failure is recorded (by name) for one log line.
    fn keychain(&self, key: &str, failed: &mut Vec<String>) -> Option<String> {
        match self.store.get(key) {
            Ok(v) => v.filter(|v| !v.is_empty()),
            Err(_) => {
                failed.push(key.to_string());
                None
            }
        }
    }

    /// Value lookups for one request (agent creation): app env → login
    /// shell → keychain, each key read from the keychain at most once.
    pub fn lookup(&self) -> KeyLookup<'_> {
        KeyLookup {
            resolver: self,
            cache: RefCell::new(HashMap::new()),
            failed: RefCell::new(Vec::new()),
        }
    }

    /// Where every key comes from, for one request: the keychain is read
    /// once per known key name, up front, and every status question is
    /// answered from that snapshot.
    pub fn status(&self) -> KeyStatus<'_> {
        let mut failed = Vec::new();
        let keychain = known_keys()
            .into_keys()
            .filter(|key| self.keychain(key, &mut failed).is_some())
            .collect();
        log_failures(&failed);
        KeyStatus {
            resolver: self,
            keychain,
        }
    }

    pub fn store_label(&self) -> &'static str {
        self.store.label()
    }

    /// Save `value` for a known key name in the keychain.
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        check_known(key)?;
        if value.trim().is_empty() {
            return Err(format!("the value for {key} is empty"));
        }
        if value.contains(['\n', '\r', '\0']) {
            return Err(format!("the value for {key} must be a single line"));
        }
        self.store.set(key, value)
    }

    /// Copy the value the app currently resolves from the environment or
    /// the login shell into the keychain (the value never leaves Rust).
    pub fn save_to_keychain(&self, key: &str) -> Result<(), String> {
        check_known(key)?;
        let value = (self.env)(key)
            .or_else(|| self.shell(key))
            .ok_or_else(|| format!("{key} is not in the app's environment or login shell"))?;
        self.store.set(key, &value)
    }

    pub fn remove(&self, key: &str) -> Result<bool, String> {
        check_known(key)?;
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

fn check_known(key: &str) -> Result<(), String> {
    if known_keys().contains_key(key) {
        Ok(())
    } else {
        Err(format!("{key} is not a provider key the catalog knows"))
    }
}

// ── DTOs (names and sources only) ─────────────────────────────────────────

/// One row of the Settings page's Keys table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderKeyRow {
    pub key: String,
    /// Agents (`/add` names) that accept it.
    pub used_by: Vec<String>,
    pub source: KeySource,
    /// The keychain holds it (it may still come from an earlier source).
    pub in_keychain: bool,
}

/// The Provider keys page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ProviderKeys {
    pub rows: Vec<ProviderKeyRow>,
    /// "macOS Keychain" / "Secret Service".
    pub store: String,
    pub import_login_shell: bool,
    pub login_shell: LoginShellStatus,
}

/// Every known key's row, sorted by name.
pub fn overview(resolver: &KeyResolver, import_login_shell: bool) -> ProviderKeys {
    let status = resolver.status();
    ProviderKeys {
        rows: known_keys()
            .into_iter()
            .map(|(key, used_by)| ProviderKeyRow {
                source: status.source(&key),
                in_keychain: status.in_keychain(&key),
                key,
                used_by,
            })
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

impl ShellRunner for LoginShell {
    fn run(&self, timeout: Duration) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new(&self.shell);
        cmd.args(["-l", "-c", LOGIN_SHELL_SCRIPT]);
        run_with_timeout(cmd, timeout)
    }
}

/// Printed before `env -0` so whatever the profile prints first is ignored.
pub const ENV_MARKER: &[u8] = b"\0NSB_ENV_START\0";
/// What the login shell runs: the marker, then the environment.
pub const LOGIN_SHELL_SCRIPT: &str = "printf '\\0NSB_ENV_START\\0'; env -0";
/// The most output the import reads from the shell.
pub const MAX_SHELL_OUTPUT: u64 = 1 << 20;

/// Kill every process in group `pgid` (the shell and anything its profile
/// started); a group that is already gone is fine.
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
pub fn run_with_timeout(mut cmd: Command, timeout: Duration) -> Result<Vec<u8>, String> {
    use std::os::unix::process::CommandExt;
    let shown = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("could not start {shown}: {e}"))?;
    let pgid = child.id();
    let fail = |child: &mut std::process::Child, msg: String| {
        kill_group(pgid);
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
    let timed_out = || format!("{shown} did not finish within {} s", timeout.as_secs_f32());
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => return fail(&mut child, timed_out()),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return fail(&mut child, format!("waiting for {shown}: {e}")),
        }
    };
    let out = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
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
    kill_group(pgid);
    if out.len() as u64 > MAX_SHELL_OUTPUT {
        return Err(format!(
            "{shown} printed more than {} KiB",
            MAX_SHELL_OUTPUT / 1024
        ));
    }
    if !status.success() {
        return Err(format!("{shown} exited with {status}"));
    }
    Ok(out)
}

/// `NAME=value\0…` → only the `known` names with non-empty values.
pub fn parse_env0(bytes: &[u8], known: &BTreeMap<String, Vec<String>>) -> HashMap<String, String> {
    bytes
        .split(|b| *b == 0)
        .filter_map(|entry| {
            let text = std::str::from_utf8(entry).ok()?;
            let (name, value) = text.split_once('=')?;
            (known.contains_key(name) && !value.is_empty())
                .then(|| (name.to_string(), value.to_string()))
        })
        .collect()
}

/// Run the login shell once and keep only the known provider key names
/// printed after [`ENV_MARKER`].
pub fn import_login_shell(
    runner: &dyn ShellRunner,
    timeout: Duration,
) -> Result<HashMap<String, String>, String> {
    let out = runner.run(timeout)?;
    let Some(at) = out.windows(ENV_MARKER.len()).position(|w| w == ENV_MARKER) else {
        return Err("the login shell did not print its environment".into());
    };
    let env = &out[at + ENV_MARKER.len()..];
    if !env.contains(&0) && !env.is_empty() {
        return Err("the login shell's env does not support -0".into());
    }
    Ok(parse_env0(env, &known_keys()))
}

#[cfg(test)]
#[path = "keys_tests.rs"]
mod tests;
