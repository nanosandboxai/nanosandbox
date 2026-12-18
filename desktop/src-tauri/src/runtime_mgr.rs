//! Find, probe and (if needed) start the `nanosb-runtime` helper.
//!
//! Spec §4.1 / §10: one helper per `$NANOSB_HOME`, shared by every front end.
//! A helper that already answers `hello` is reused as-is — even when its
//! protocol is out of range, in which case it is reported incompatible and
//! never replaced here. Only when nothing is listening is a helper spawned,
//! detached (`setsid`) so it outlives the app; it gets [`SPAWN_WAIT`] to
//! answer. Replacing an older helper (only while no sandbox runs) and
//! restarting a dead one is [`crate::runtime_sup`]'s job; [`SignalStopper`]
//! stops the helper serving this app's socket.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::{helper_diag, preflight};

/// Where the helper the app is talking to came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RuntimeSource {
    /// A helper was already listening (started by another client or earlier run).
    Running,
    /// The app started the helper bundled with it.
    SpawnedBundled,
    /// The app started an installed helper (`NANOSB_RUNTIME_BIN`, `$NANOSB_HOME/bin`, `PATH`).
    SpawnedInstalled,
}

/// The helper the app is connected to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RuntimeStatus {
    pub helper_socket: PathBuf,
    /// Helper build version (e.g. `0.3.0`).
    pub runtime_version: String,
    /// Negotiated protocol version (e.g. `1.0.0`).
    pub protocol_version: String,
    /// Capability wire names (`lifecycle`, `exec_pty`, …).
    pub capabilities: Vec<String>,
    pub source: RuntimeSource,
    /// Whether `protocol_version` is within [`PROTOCOL_MIN`, `PROTOCOL_MAX_EXCLUSIVE`).
    pub compatible: bool,
    /// The resolved `nanosb-runtime` executable, if one was found. Used to
    /// spawn supervisors (`nanosb-runtime __supervise`).
    pub runtime_exe: Option<PathBuf>,
    /// This app's version (the `VERSION` it was built from).
    pub app_version: String,
    /// The helper is older than this app (`runtime_version` < `app_version`):
    /// some features are unavailable until Nanosandbox is updated.
    pub outdated: bool,
}

/// Inputs to [`ensure`]; [`RuntimeCfg::from_env`] builds the real one.
#[derive(Debug, Clone)]
pub struct RuntimeCfg {
    pub helper_socket: PathBuf,
    pub nanosb_home: PathBuf,
    /// `NANOSB_RUNTIME_BIN`.
    pub runtime_bin_env: Option<PathBuf>,
    /// `PATH`.
    pub path_env: Option<OsString>,
    /// The helper shipped with the app (Tauri `externalBin`), if any.
    pub bundled: Option<PathBuf>,
    pub probe_timeout: Duration,
    pub spawn_wait: Duration,
    /// Reads a helper executable's version (`<exe> --version`); a seam for
    /// tests. `None` when it cannot tell (0.3.0 helpers have no `--version`).
    pub version_of: fn(&Path) -> Option<String>,
    /// Pre-flight checks before spawning `exe` ([`preflight`]); a seam for tests.
    pub preflight: fn(&Path, &RuntimeCfg) -> preflight::Report,
    /// Sandboxes running on this `$NANOSB_HOME` ([`running_sandboxes`]); a seam for tests.
    pub running_sandboxes: fn(&Path) -> usize,
    /// Free bytes on the filesystem holding a path ([`preflight::free_bytes`];
    /// `None`: unknown), checked before installing the bundled runtime; a seam for tests.
    pub free_bytes: fn(&Path) -> Option<u64>,
    /// The machine prerequisites that fail (Windows: the `nanosb doctor`
    /// machine checks; none elsewhere), checked once; a seam for tests.
    pub machine_problems: fn() -> Vec<preflight::Problem>,
}

/// What [`ensure_progress`] reports while it works (the runtime state).
pub trait Progress {
    /// Nothing answers on the socket: a helper is about to be spawned.
    fn spawning(&self) {}
    /// The spawned helper has not answered within [`STARTING_AFTER`].
    fn slow(&self) {}
    /// The pre-flight checks found something (fixed, or to show once).
    fn preflight(&self, _report: &preflight::Report) {}
    /// A helper was started (its pid, when the spawner knows it).
    fn spawned(&self, _helper: &SpawnedHelper) {}
}

/// A [`Progress`] that ignores everything.
pub struct Quiet;
impl Progress for Quiet {}

/// Why [`ensure_progress`] failed.
#[derive(Debug, Clone)]
pub struct StartFailure {
    pub error: ApiError,
    /// Whether trying again may help (a helper that exited or did not answer
    /// in time); `false` for what only the user can fix (no helper installed,
    /// a socket path that is too long, a full disk, an incompatible helper).
    pub retry: bool,
    /// The last line the helper wrote to its log, if any.
    pub log_line: Option<String>,
}

impl StartFailure {
    fn fixed(error: ApiError) -> Self {
        Self {
            error,
            retry: false,
            log_line: None,
        }
    }

    fn transient(error: ApiError) -> Self {
        Self {
            error,
            retry: true,
            log_line: None,
        }
    }
}

/// Starts a helper. Injected so tests can record spawns instead of running one.
pub trait Spawner {
    /// Start `exe serve --socket <socket>`, its stderr appended to `log`.
    fn spawn(&self, exe: &Path, socket: &Path, log: &Path) -> io::Result<SpawnedHelper>;
}

/// What [`ensure_with`] can learn about a helper it started: its pid (when
/// the spawner knows it) and whether it has exited (and how). A helper that
/// keeps running reports nothing.
#[derive(Debug, Clone, Default)]
pub struct SpawnedHelper {
    exit: Arc<Mutex<Option<String>>>,
    pid: Option<i32>,
}

impl SpawnedHelper {
    /// A helper started as process `pid`.
    pub fn with_pid(pid: i32) -> Self {
        Self {
            pid: Some(pid),
            ..Self::default()
        }
    }

    /// The started process's pid, if known.
    pub fn pid(&self) -> Option<i32> {
        self.pid
    }

    /// Record that the helper exited (`how`: e.g. `exit status: 1`).
    pub fn mark_exited(&self, how: String) {
        *self.exit.lock().unwrap_or_else(|p| p.into_inner()) = Some(how);
    }

    /// How the helper exited, if it has.
    pub fn exited(&self) -> Option<String> {
        self.exit.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// The helper's name (Tauri `externalBin` / installed name, and the first
/// word of its `--version` line).
pub const RUNTIME_BIN_NAME: &str = "nanosb-runtime";
/// The helper's file name: [`RUNTIME_BIN_NAME`] plus the platform's
/// executable suffix (`nanosb-runtime.exe` on Windows).
#[cfg(windows)]
pub const RUNTIME_EXE: &str = "nanosb-runtime.exe";
/// The helper's file name: [`RUNTIME_BIN_NAME`] plus the platform's
/// executable suffix (`nanosb-runtime.exe` on Windows).
#[cfg(not(windows))]
pub const RUNTIME_EXE: &str = RUNTIME_BIN_NAME;

/// Lowest protocol version this app speaks (inclusive).
pub const PROTOCOL_MIN: &str = "1.0.0";
/// First protocol version this app does **not** speak (exclusive).
pub const PROTOCOL_MAX_EXCLUSIVE: &str = "2.0.0";

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
/// How long a spawned helper gets to answer `hello` (a cold start on a busy
/// machine — Gatekeeper, a first `dyld` load — can take seconds).
pub const SPAWN_WAIT: Duration = Duration::from_secs(20);
/// After this, a start still waiting is reported (`Starting the runtime…`).
pub const STARTING_AFTER: Duration = Duration::from_millis(500);
const SPAWN_POLL: Duration = Duration::from_millis(50);
/// Cross-process lock serializing helper spawns, relative to `$NANOSB_HOME`.
pub const SPAWN_LOCK_FILE: &str = "helper.spawn.lock";

impl RuntimeCfg {
    /// The real configuration: `$NANOSB_HOME/helper.sock`, `NANOSB_RUNTIME_BIN`,
    /// `PATH`, and the app's bundled helper (`bundled`, if resolved).
    ///
    /// Windows: the bundled helper is never started from the app's folder.
    /// The runtime loads `krun.dll`, `libkrunfw.dll` and `krun-init` from
    /// its own folder (or `NANOSB_DEPS_DIR`) and `gvproxy.exe` beside them,
    /// and the app's folder holds none of them (they are resources), so it
    /// runs only once installed into `$NANOSB_HOME\bin` ([`crate::bundled`]).
    pub fn from_env(bundled: Option<PathBuf>) -> Self {
        let bundled = if cfg!(windows) { None } else { bundled };
        let nanosb_home = nanosb_host::supervisor::nanosb_home();
        Self {
            helper_socket: nanosb_home.join(nanosb_protocol::HELPER_SOCKET_FILE),
            nanosb_home,
            runtime_bin_env: std::env::var_os("NANOSB_RUNTIME_BIN")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            path_env: std::env::var_os("PATH"),
            bundled,
            probe_timeout: PROBE_TIMEOUT,
            spawn_wait: SPAWN_WAIT,
            version_of: helper_version_of,
            preflight: real_preflight,
            running_sandboxes,
            free_bytes: preflight::free_bytes,
            machine_problems: real_machine_problems,
        }
    }
}

/// [`preflight::Host::machine_problems`] on the real host.
fn real_machine_problems() -> Vec<preflight::Problem> {
    use preflight::Host;
    preflight::RealHost.machine_problems()
}

/// [`preflight::run`] on the real host.
fn real_preflight(exe: &Path, cfg: &RuntimeCfg) -> preflight::Report {
    preflight::run(exe, &cfg.nanosb_home, &preflight::RealHost)
}

/// Sandboxes whose supervisor is alive under `nanosb_home/sandboxes` (read
/// from disk, so it works while no helper answers).
pub fn running_sandboxes(nanosb_home: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(nanosb_home.join("sandboxes")) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| nanosb_host::supervisor::client::SupervisorClient::at(e.path()).is_running())
        .count()
}

/// The bundled helper's location: Tauri places `externalBin` sidecars next to
/// the app executable (`Contents/MacOS/` on macOS, beside the binary on Linux).
/// Returns `None` when it is not there (e.g. a dev build without Task 12's
/// bundling), so resolution falls through to `RuntimeUnavailable`.
pub fn bundled_runtime_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.join(RUNTIME_EXE);
    is_executable(&cand).then_some(cand)
}

/// Whether a helper speaking `protocol` is usable: `>=1.0.0, <2.0.0`.
pub fn is_compatible(protocol: &str) -> bool {
    nanosb_protocol::version_in_range(protocol, PROTOCOL_MIN, PROTOCOL_MAX_EXCLUSIVE)
        && nanosb_protocol::cmp_version(protocol, PROTOCOL_MAX_EXCLUSIVE)
            == std::cmp::Ordering::Less
}

/// Ensure a helper is reachable, using the real detached spawner.
pub fn ensure(cfg: &RuntimeCfg) -> Result<RuntimeStatus, ApiError> {
    ensure_with(cfg, &DetachedSpawner)
}

/// [`ensure`] with an injected [`Spawner`].
pub fn ensure_with(cfg: &RuntimeCfg, spawner: &dyn Spawner) -> Result<RuntimeStatus, ApiError> {
    ensure_progress(cfg, spawner, &Quiet).map_err(|f| f.error)
}

/// Make sure a helper answers on `cfg.helper_socket`.
///
/// 1. A helper answering `hello` on `cfg.helper_socket` is reused (`Running`),
///    compatible or not.
/// 2. A socket that accepts but does not answer is reported unavailable, not
///    replaced (spawning would unlink another client's socket).
/// 3. Only when nothing is listening: take the cross-process
///    `$NANOSB_HOME/helper.spawn.lock`, re-probe (another app instance, the
///    TUI or an SDK may have started one meanwhile — then it is `Running`),
///    and only then resolve `nanosb-runtime`, run the [`preflight`] checks,
///    spawn it detached and wait up to `cfg.spawn_wait` for `hello`
///    (`progress.slow()` after [`STARTING_AFTER`]). The lock is held until
///    `hello` answers, so at most one front end spawns per `$NANOSB_HOME`.
///
/// A socket path that does not fit `sun_path` is reported before anything
/// else (nothing can listen there, and a helper would only fail to bind). A
/// helper that exits or does not answer is reported with the last line it
/// wrote to `$NANOSB_HOME/logs/helper.log`.
pub fn ensure_progress(
    cfg: &RuntimeCfg,
    spawner: &dyn Spawner,
    progress: &dyn Progress,
) -> Result<RuntimeStatus, StartFailure> {
    #[cfg(unix)]
    if let Some(e) = helper_diag::socket_path_error(&cfg.helper_socket, helper_diag::SUN_PATH_LEN) {
        return Err(StartFailure::fixed(e));
    }
    let resolved = resolve_runtime(cfg);
    let exe = resolved.as_ref().map(|(p, _)| p.clone());
    if let Some(found) = existing_helper(cfg, exe) {
        return found;
    }

    let Some((exe, source)) = resolved else {
        return Err(StartFailure::fixed(ApiError::runtime_unavailable(format!(
            "no helper is listening on {} and {RUNTIME_BIN_NAME} was not found \
             (checked NANOSB_RUNTIME_BIN, {}, PATH, and the app bundle)",
            cfg.helper_socket.display(),
            cfg.nanosb_home.join("bin").join(RUNTIME_EXE).display()
        ))));
    };

    let lock_path = cfg.nanosb_home.join(SPAWN_LOCK_FILE);
    let _spawn_lock = nanosb_host::lock::lock_exclusive(&lock_path).map_err(|e| {
        StartFailure::transient(ApiError::runtime_unavailable(format!(
            "cannot lock {}: {e}",
            lock_path.display()
        )))
    })?;
    if let Some(found) = existing_helper(cfg, Some(exe.clone())) {
        return found;
    }

    let checks = (cfg.preflight)(&exe, cfg);
    if checks != preflight::Report::default() {
        progress.preflight(&checks);
    }
    if let Some(fatal) = checks.fatal {
        return Err(StartFailure::fixed(ApiError::runtime_unavailable(format!(
            "{}\nHelper: {}",
            fatal.sentence(),
            exe.display()
        ))));
    }

    progress.spawning();
    let log = helper_diag::helper_log_path(&cfg.nanosb_home);
    let from = helper_diag::prepare_log(&log).map_err(|e| {
        StartFailure::fixed(ApiError::runtime_unavailable(format!(
            "cannot open {}: {e}",
            log.display()
        )))
    })?;
    let child = spawner.spawn(&exe, &cfg.helper_socket, &log).map_err(|e| {
        StartFailure::transient(ApiError::runtime_unavailable(format!(
            "failed to start {}: {e}",
            exe.display()
        )))
    })?;
    progress.spawned(&child);

    let started = std::time::Instant::now();
    let deadline = started + cfg.spawn_wait;
    let mut slow = false;
    loop {
        if let Probe::Hello(h) = probe(&cfg.helper_socket, cfg.probe_timeout) {
            return Ok(status(cfg, h, source, Some(exe)));
        }
        let exited = child.exited();
        let now = std::time::Instant::now();
        if exited.is_some() || now >= deadline {
            let tail = helper_diag::log_tail(&log, from);
            let paths = format!(
                "Helper: {}\nSocket: {}\nLog: {}",
                exe.display(),
                cfg.helper_socket.display(),
                log.display()
            );
            let summary = match (exited, tail.as_deref()) {
                (Some(_), Some(line)) => format!("Runtime helper exited: {line}."),
                (Some(how), None) => {
                    format!("Runtime helper exited ({how}) without an error message.")
                }
                (None, Some(line)) => format!(
                    "Runtime helper did not answer within {} ms: {line}.",
                    cfg.spawn_wait.as_millis()
                ),
                (None, None) => format!(
                    "Runtime helper did not answer within {} ms.",
                    cfg.spawn_wait.as_millis()
                ),
            };
            return Err(StartFailure {
                error: ApiError::runtime_unavailable(format!("{summary}\n{paths}")),
                retry: true,
                log_line: tail,
            });
        }
        if !slow && now.duration_since(started) >= STARTING_AFTER {
            slow = true;
            progress.slow();
        }
        std::thread::sleep(SPAWN_POLL);
    }
}

/// Probe the socket; `None` means nothing is listening (safe to spawn).
fn existing_helper(
    cfg: &RuntimeCfg,
    exe: Option<PathBuf>,
) -> Option<Result<RuntimeStatus, StartFailure>> {
    match probe(&cfg.helper_socket, cfg.probe_timeout) {
        Probe::Absent => None,
        Probe::Hello(h) => Some(Ok(status(cfg, h, RuntimeSource::Running, exe))),
        Probe::Refused(why) => Some(Err(StartFailure::fixed(ApiError::new(
            ApiErrorCode::RuntimeIncompatible,
            format!(
                "the helper on {} refused this app's protocol range: {why}",
                cfg.helper_socket.display()
            ),
        )))),
        Probe::Listening(why) => Some(Err(StartFailure::transient(ApiError::runtime_unavailable(
            format!(
                "a helper is listening on {} but did not complete hello: {why}",
                cfg.helper_socket.display()
            ),
        )))),
    }
}

/// Whether something accepts connections on `socket` (a helper, answering
/// or not).
pub fn is_listening(socket: &Path, timeout: Duration) -> bool {
    !matches!(probe(socket, timeout), Probe::Absent)
}

/// The executable a new helper would be started from, when its version is
/// known and newer than `running` (the version of the helper answering now).
pub fn newer_runtime(cfg: &RuntimeCfg, running: &str) -> Option<(PathBuf, String)> {
    let (exe, _) = resolve_runtime(cfg)?;
    let v = (cfg.version_of)(&exe)?;
    is_outdated(running, &v).then_some((exe, v))
}

/// The executable used to spawn sandbox supervisors
/// (`<exe> __supervise …`): the resolved helper, else `nanosb-runtime` on `PATH`.
pub fn supervisor_exe(status: &RuntimeStatus) -> PathBuf {
    status
        .runtime_exe
        .clone()
        .unwrap_or_else(|| PathBuf::from(RUNTIME_BIN_NAME))
}

pub use crate::runtime_sup::RuntimeMonitor;

enum Probe {
    /// Nothing accepts connections on the socket.
    Absent,
    /// The helper answered `hello` with `incompatible_version`.
    Refused(String),
    /// Something accepted but `hello` failed (busy, garbage, closed).
    Listening(String),
    Hello(nanosb_protocol::HelloResponse),
}

fn probe(socket: &Path, timeout: Duration) -> Probe {
    match nanosb_client::SandboxClient::probe(socket, timeout) {
        Ok(h) => Probe::Hello(h),
        Err(nanosb_client::Error::Connect(_)) => Probe::Absent,
        Err(e) if e.code() == Some(nanosb_protocol::ErrorCode::IncompatibleVersion) => {
            Probe::Refused(e.to_string())
        }
        Err(e) => Probe::Listening(e.to_string()),
    }
}

/// This app's version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The numeric `x.y.z` core of a version (`0.3.0-test` → `0.3.0`).
fn version_core(v: &str) -> &str {
    v.split(['-', '+']).next().unwrap_or(v).trim()
}

/// Whether helper version `runtime` is older than app version `app`.
pub fn is_outdated(runtime: &str, app: &str) -> bool {
    nanosb_protocol::cmp_version(version_core(runtime), version_core(app))
        == std::cmp::Ordering::Less
}

fn status(
    cfg: &RuntimeCfg,
    h: nanosb_protocol::HelloResponse,
    source: RuntimeSource,
    runtime_exe: Option<PathBuf>,
) -> RuntimeStatus {
    RuntimeStatus {
        app_version: APP_VERSION.to_string(),
        outdated: is_outdated(&h.helper_version, APP_VERSION),
        helper_socket: cfg.helper_socket.clone(),
        compatible: is_compatible(&h.protocol),
        runtime_version: h.helper_version,
        protocol_version: h.protocol,
        capabilities: h
            .capabilities
            .iter()
            .map(|c| c.as_str().to_string())
            .collect(),
        source,
        runtime_exe,
    }
}

/// Resolve `nanosb-runtime` like the SDK `ManagedRuntime` (spec §4.1):
/// `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin` → `PATH` → bundled sidecar.
/// Only consulted when no helper is running (a running one is never
/// replaced). An explicit `NANOSB_RUNTIME_BIN` always wins; an installed
/// helper from `$NANOSB_HOME/bin` or `PATH` loses to the bundled one when
/// the bundled one is newer — or when the installed one's version cannot be
/// read (0.3.0 helpers have no `--version`) while the bundled one's can.
fn resolve_runtime(cfg: &RuntimeCfg) -> Option<(PathBuf, RuntimeSource)> {
    if let Some(env) = cfg.runtime_bin_env.clone().filter(|p| is_executable(p)) {
        return Some((env, RuntimeSource::SpawnedInstalled));
    }
    let bundled = cfg.bundled.clone().filter(|p| is_executable(p));
    let installed = std::iter::once(cfg.nanosb_home.join("bin").join(RUNTIME_EXE))
        .chain(
            cfg.path_env
                .iter()
                .flat_map(std::env::split_paths)
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| d.join(RUNTIME_EXE)),
        )
        .find(|p| is_executable(p));
    match (installed, bundled) {
        (Some(installed), Some(bundled)) => {
            let bundled_newer = (cfg.version_of)(&bundled)
                .is_some_and(|b| (cfg.version_of)(&installed).is_none_or(|i| is_outdated(&i, &b)));
            Some(if bundled_newer {
                (bundled, RuntimeSource::SpawnedBundled)
            } else {
                (installed, RuntimeSource::SpawnedInstalled)
            })
        }
        (Some(installed), None) => Some((installed, RuntimeSource::SpawnedInstalled)),
        (None, Some(bundled)) => Some((bundled, RuntimeSource::SpawnedBundled)),
        (None, None) => None,
    }
}

/// How long `<exe> --version` may take ([`helper_version_of`]). Windows
/// gets longer: the first run of a freshly installed exe is often held up
/// by an anti-malware scan.
pub const VERSION_TIMEOUT: Duration = if cfg!(windows) {
    Duration::from_secs(15)
} else {
    Duration::from_secs(2)
};

/// `<exe> --version` → the version it prints (`nanosb-runtime 0.3.1`), with
/// a timeout ([`VERSION_TIMEOUT`]). `None` when it fails, prints nothing
/// usable or hangs: a 0.3.0 helper exits 2 ("unknown command") without
/// serving. Only a finished run is cached: a run cut off by the timeout is
/// tried again next time.
pub fn helper_version_of(exe: &Path) -> Option<String> {
    use std::collections::HashMap;
    use std::time::SystemTime;
    // Cached per (path, mtime, size): `ensure` runs on every refresh.
    type Key = (PathBuf, Option<SystemTime>, u64);
    static CACHE: Mutex<Option<HashMap<Key, Option<String>>>> = Mutex::new(None);
    let meta = std::fs::metadata(exe).ok()?;
    let key = (exe.to_path_buf(), meta.modified().ok(), meta.len());
    if let Some(hit) = CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .get(&key)
    {
        return hit.clone();
    }
    let v = match run_version(exe, VERSION_TIMEOUT) {
        Ran::Finished(v) => v,
        Ran::TimedOut => return None,
    };
    CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(key, v.clone());
    v
}

/// The outcome of [`run_version`].
#[derive(Debug, PartialEq, Eq)]
enum Ran {
    /// It ran to the end (`None`: no version, failed or could not start).
    Finished(Option<String>),
    /// Killed at the timeout: unknown for now, not cached.
    TimedOut,
}

fn run_version(exe: &Path, timeout: Duration) -> Ran {
    Ran::Finished(match run_version_inner(exe, timeout) {
        Err(()) => return Ran::TimedOut,
        Ok(v) => v,
    })
}

fn run_version_inner(exe: &Path, timeout: Duration) -> Result<Option<String>, ()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Windows: no console window for the console program (a no-op elsewhere).
    nanosb_platform::process::command_no_window(&mut cmd);
    nanosb_platform::process::no_inherited_fds(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return Ok(None);
    };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(());
            }
        }
    }
    let Ok(out) = child.wait_with_output() else {
        return Ok(None);
    };
    if !out.status.success() {
        return Ok(None);
    }
    Ok(parse_version_line(&String::from_utf8_lossy(&out.stdout)))
}

/// `nanosb-runtime 0.3.1` → `0.3.1`.
fn parse_version_line(out: &str) -> Option<String> {
    let v = out.trim().strip_prefix(RUNTIME_BIN_NAME)?.trim();
    (!v.is_empty() && v.starts_with(|c: char| c.is_ascii_digit())).then(|| v.to_string())
}

#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    // No exec bit: a regular file under the executable's name is one.
    std::fs::metadata(path).is_ok_and(|m| m.is_file())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Spawns `exe serve --socket <socket>` in a new session (`setsid`; on
/// Windows `nanosb_platform::process::configure_detached`: no console, out of
/// the app's job) so the helper outlives the app and is not hit by the app's
/// terminal signals. Its stderr is appended to `log` (a file, never a pipe:
/// see [`helper_diag`]).
pub struct DetachedSpawner;

impl Spawner for DetachedSpawner {
    fn spawn(&self, exe: &Path, socket: &Path, log: &Path) -> io::Result<SpawnedHelper> {
        use std::process::{Command, Stdio};

        let mut cmd = Command::new(exe);
        cmd.arg("serve")
            .arg("--socket")
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(helper_diag::open_log(log)?);
        detach(&mut cmd);
        // The helper outlives the app: it must hold none of the app's
        // descriptors (e.g. the MCP sign-in proxy's listener, whose port
        // would stay taken at the next launch).
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        let mut child = cmd.spawn()?;
        // `setsid` in the child, no fork after it: this pid is the helper's.
        let spawned = match i32::try_from(child.id()) {
            Ok(pid) => SpawnedHelper::with_pid(pid),
            // Outside pid_t (cannot happen): unknown, so never "owned".
            Err(_) => SpawnedHelper::default(),
        };
        let exited = spawned.clone();
        // Reap it if it exits while the app runs (and say how); after the app
        // quits it is re-parented to init.
        std::thread::spawn(move || {
            let how = match child.wait() {
                Ok(status) => status.to_string(),
                Err(e) => format!("unknown exit: {e}"),
            };
            exited.mark_exited(how);
        });
        Ok(spawned)
    }
}

/// Start `cmd` in its own session (`setsid` between fork and exec).
#[cfg(unix)]
fn detach(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `setsid` is async-signal-safe and touches no Rust state, so
    // it is sound to call between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Start `cmd` detached: no console window, its own process group, out of
/// the app's job where the job allows it.
#[cfg(windows)]
fn detach(cmd: &mut std::process::Command) {
    nanosb_platform::process::configure_detached(cmd);
}

#[cfg(test)]
#[path = "runtime_mgr_tests.rs"]
mod tests;
