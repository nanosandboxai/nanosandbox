//! Find, probe and (if needed) start the `nanosb-runtime` helper.
//!
//! Spec §4.1 / §10: the app's helper listens on its own socket,
//! `$NANOSB_HOME/desktop/helper.sock` ([`HELPER_SOCKET`]), so a helper of
//! another installation (the CLI's, an SDK's, or one an older app version
//! left on `$NANOSB_HOME/helper.sock`) is never mistaken for the app's.
//! A helper that already answers `hello` there is reused as-is — even when its
//! protocol is out of range, in which case it is reported incompatible and
//! never replaced here. Only when nothing is listening is a helper spawned,
//! detached (`setsid`; on Windows a detached process outside the app's job)
//! so it outlives the app; it gets [`SPAWN_WAIT`] to answer. Replacing an
//! older helper (at launch even while sandboxes run, later only while none
//! runs) and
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
    /// The app started its own runtime (the copy of its bundle in
    /// `$NANOSB_HOME/desktop/runtime/<version>`, or `NANOSB_RUNTIME_DIR`).
    SpawnedBundled,
    /// The app started an installed helper: `NANOSB_RUNTIME_BIN`, or in a dev
    /// build without a bundle `$NANOSB_HOME/bin` / `PATH`.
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
    /// The app's own runtime folder (`bin/`, `libs/`, `guest-bin/`): the
    /// version folder its bundle is installed into, or an explicit
    /// `NANOSB_RUNTIME_DIR`. Set, the helper comes only from
    /// `<dir>/bin/nanosb-runtime` (never `$NANOSB_HOME/bin` or `PATH`);
    /// `None` in a dev build without a bundle.
    pub runtime_dir: Option<PathBuf>,
    pub probe_timeout: Duration,
    pub spawn_wait: Duration,
    /// Reads a helper executable's version (`<exe> --version`); a seam for
    /// tests. `None` when it cannot tell (0.3.0 helpers have no `--version`).
    pub version_of: fn(&Path) -> Option<String>,
    /// Pre-flight checks before spawning `exe` ([`preflight`]); a seam for tests.
    pub preflight: fn(&Path, &RuntimeCfg) -> preflight::Report,
    /// Sandboxes running on this `$NANOSB_HOME` ([`running_sandboxes`]); a seam for tests.
    pub running_sandboxes: fn(&Path) -> usize,
    /// The app's runtime versions the running sandboxes' supervisors run
    /// from ([`versions_in_use`]); a seam for tests.
    pub versions_in_use: fn(&Path) -> Option<Vec<String>>,
    /// Free bytes on the filesystem holding a path ([`preflight::free_bytes`];
    /// `None`: unknown), checked before installing the bundled runtime; a seam for tests.
    pub free_bytes: fn(&Path) -> Option<u64>,
    /// The machine prerequisites that fail (Windows: the `nanosb doctor`
    /// machine checks; none elsewhere), checked once; a seam for tests.
    pub machine_problems: fn() -> Vec<preflight::Problem>,
    /// The startup screen's step 1: this computer's platform label and its
    /// host checks ([`real_host_checks`]); a seam for tests.
    pub host_checks: fn() -> (String, Vec<nanosb_host::doctor::Check>),
    /// The startup screen's step 3: the runtime files and the helper's
    /// signature ([`real_file_checks`]); a seam for tests.
    pub file_checks: fn(&RuntimeCfg) -> Vec<nanosb_host::doctor::Check>,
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
/// The app helper's socket, relative to `$NANOSB_HOME`.
pub const HELPER_SOCKET: &str = "desktop/helper.sock";
/// Cross-process lock serializing the app's helper spawns, relative to `$NANOSB_HOME`.
pub const SPAWN_LOCK_FILE: &str = "desktop/helper.spawn.lock";

/// The env var naming a runtime installation's own files (`bin/`, `libs/`,
/// `guest-bin/`); mirrors `runtime_config::RUNTIME_DIR_ENV` (the desktop
/// does not link the runtime's crates). The runtime, its supervisors and
/// `nanosb_host::deploy::guest_bin_dir` use only that folder's files.
pub const RUNTIME_DIR_ENV: &str = "NANOSB_RUNTIME_DIR";

/// The runtime folder the app uses, chosen once at launch ([`choose_runtime_dir`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeDir {
    /// The user set [`RUNTIME_DIR_ENV`] to an existing absolute folder: used
    /// as is, never written.
    Explicit(PathBuf),
    /// The app's own version folder, installed from its bundle.
    Own(PathBuf),
}

impl RuntimeDir {
    pub fn path(&self) -> &Path {
        match self {
            Self::Explicit(p) | Self::Own(p) => p,
        }
    }
}

/// Which runtime folder the app uses: an explicit [`RUNTIME_DIR_ENV`]
/// (`explicit`, the `runtime_config::runtime_dir_from` rule: an existing
/// absolute folder), else with a bundle `$NANOSB_HOME/desktop/runtime/<APP_VERSION>`,
/// else none (a dev build: `NANOSB_RUNTIME_BIN`, `$NANOSB_HOME/bin`, `PATH`).
pub fn choose_runtime_dir(
    explicit: Option<&std::ffi::OsStr>,
    has_bundle: bool,
    nanosb_home: &Path,
) -> Option<RuntimeDir> {
    if let Some(dir) = preflight::install_root(explicit) {
        return Some(RuntimeDir::Explicit(dir));
    }
    has_bundle.then(|| RuntimeDir::Own(crate::bundled::version_dir(nanosb_home, APP_VERSION)))
}

/// At launch, before anything spawns: choose the runtime folder and, for the
/// app's own one, create it (so it counts as an existing folder) and set
/// [`RUNTIME_DIR_ENV`] for this process, which the helper, every supervisor
/// the app starts and the in-process lookups (exec agent, pre-flight)
/// inherit. A dev build without a bundle sets nothing.
pub fn select_runtime_dir(nanosb_home: &Path) -> Option<RuntimeDir> {
    let choice = choose_runtime_dir(
        std::env::var_os(RUNTIME_DIR_ENV).as_deref(),
        bundled_runtime_path().is_some(),
        nanosb_home,
    );
    if let Some(RuntimeDir::Own(dir)) = &choice {
        if let Err(e) = std::fs::create_dir_all(dir) {
            eprintln!("nanosb-desktop: cannot create {}: {e}", dir.display());
        }
        // Single-threaded here (before Tauri starts), so no reader races it.
        std::env::set_var(RUNTIME_DIR_ENV, dir);
    }
    choice
}

impl RuntimeCfg {
    /// The real configuration: `$NANOSB_HOME/desktop/helper.sock`,
    /// `NANOSB_RUNTIME_BIN`, `PATH`, and the app's runtime folder
    /// (`runtime_dir`, [`select_runtime_dir`]).
    ///
    /// Windows: the bundled helper is never started from the app's folder.
    /// The runtime loads `krun.dll`, `libkrunfw.dll` and `krun-init` from
    /// its own folder (or `NANOSB_DEPS_DIR`) and `gvproxy.exe` beside them,
    /// and the app's folder holds none of them (they are resources), so it
    /// runs only from its version folder's `bin\` ([`crate::bundled`]).
    pub fn from_env(runtime_dir: Option<PathBuf>) -> Self {
        let nanosb_home = nanosb_host::supervisor::nanosb_home();
        Self {
            helper_socket: nanosb_home.join(HELPER_SOCKET),
            nanosb_home,
            runtime_bin_env: std::env::var_os("NANOSB_RUNTIME_BIN")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            path_env: std::env::var_os("PATH"),
            runtime_dir,
            probe_timeout: PROBE_TIMEOUT,
            spawn_wait: SPAWN_WAIT,
            version_of: helper_version_of,
            preflight: real_preflight,
            running_sandboxes,
            versions_in_use,
            free_bytes: preflight::free_bytes,
            machine_problems: real_machine_problems,
            host_checks: real_host_checks,
            file_checks: real_file_checks,
        }
    }
}

/// [`preflight::Host::machine_problems`] on the real host.
fn real_machine_problems() -> Vec<preflight::Problem> {
    use preflight::Host;
    preflight::RealHost.machine_problems()
}

/// This computer's platform ("macOS 15.2 · arm64") and the doctor's host
/// checks ([`nanosb_host::doctor::host_checks`]); on Windows followed by the
/// machine checks `nanosb doctor` runs there ([`preflight::machine_checks`]).
pub fn real_host_checks() -> (String, Vec<nanosb_host::doctor::Check>) {
    use nanosb_host::doctor;
    let mut checks = doctor::host_checks(&doctor::RealProbe);
    checks.extend(preflight::machine_checks());
    (doctor::platform_label(&doctor::RealProbe), checks)
}

/// The doctor's runtime-file checks where this app's runtime looks
/// ([`preflight::file_checks`]), then the signature of the helper it would
/// start ([`preflight::signature_check`]: the app's own helper is re-signed
/// first when it lacks the entitlement).
pub fn real_file_checks(cfg: &RuntimeCfg) -> Vec<nanosb_host::doctor::Check> {
    let search = preflight::Search::real(cfg.path_env.as_deref(), cfg.runtime_dir.as_deref());
    let mut checks = preflight::file_checks(&cfg.nanosb_home, &search);
    if let Some((exe, _)) = resolve_runtime(cfg) {
        checks.extend(preflight::signature_check(
            &exe,
            &cfg.nanosb_home,
            cfg.runtime_dir.as_deref(),
            &preflight::RealHost,
            &nanosb_host::doctor::RealProbe,
        ));
        checks.extend(preflight::firmware_load_check(
            &exe,
            &cfg.nanosb_home,
            cfg.runtime_dir.as_deref(),
        ));
    }
    checks
}

/// [`preflight::run`] on the real host.
fn real_preflight(exe: &Path, cfg: &RuntimeCfg) -> preflight::Report {
    preflight::run(
        exe,
        &cfg.nanosb_home,
        cfg.runtime_dir.as_deref(),
        &preflight::RealHost,
    )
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

/// The app's runtime versions (folder names under `desktop/runtime`) the
/// running sandboxes' supervisors run from. A supervisor runs the helper's
/// own executable (`<version>/bin/nanosb-runtime`, `nanosb_host::agent::spawn`),
/// so its program path names the folder. A sandbox started by another
/// installation (the CLI) runs from elsewhere and does not count. `None`
/// when a running sandbox's supervisor cannot be read: then nothing may go.
pub fn versions_in_use(nanosb_home: &Path) -> Option<Vec<String>> {
    versions_in_use_with(nanosb_home, process_exe)
}

/// [`versions_in_use`] with the pid → program lookup as a seam.
pub fn versions_in_use_with(
    nanosb_home: &Path,
    exe_of: impl Fn(i32) -> Option<PathBuf>,
) -> Option<Vec<String>> {
    let root = crate::bundled::runtime_root(nanosb_home);
    let mut out: Vec<String> = Vec::new();
    let Ok(entries) = std::fs::read_dir(nanosb_home.join("sandboxes")) else {
        return Some(out);
    };
    for e in entries.flatten().filter(|e| e.path().is_dir()) {
        let client = nanosb_host::supervisor::client::SupervisorClient::at(e.path());
        if !client.is_running() {
            continue;
        }
        let pid = client.read_state()?.supervisor_pid?;
        let exe = exe_of(pid)?;
        if let Some(v) = version_of_exe(&root, &exe) {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    Some(out)
}

/// The version folder `exe` runs from, when it is under `root`
/// (`<root>/<version>/bin/…`). Both are canonicalized when they exist (a
/// symlinked or `/private`-prefixed path, Windows' 8.3 names); on Windows
/// the comparison ignores case and the `\\?\` prefix, as the process table
/// and `canonicalize` spell the same path differently. A running sandbox's
/// folder must never look like another one, or it would be pruned.
pub fn version_of_exe(root: &Path, exe: &Path) -> Option<String> {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    version_under(&canon(root), &canon(exe), cfg!(windows))
}

/// [`version_of_exe`] on paths as given; `windows`: `\` separators, the
/// `\\?\` / `\\?\UNC\` prefix dropped, case ignored.
pub fn version_under(root: &Path, exe: &Path, windows: bool) -> Option<String> {
    let parts = |p: &Path| -> Vec<String> {
        let s = p.to_string_lossy().into_owned();
        if !windows {
            return p
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
        }
        let s = match s.strip_prefix(r"\\?\UNC\") {
            Some(rest) => format!(r"\\{rest}"),
            None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
        };
        s.split(['/', '\\'])
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .collect()
    };
    let (r, e) = (parts(root), parts(exe));
    let same = |a: &String, b: &String| {
        if windows {
            a.to_lowercase() == b.to_lowercase()
        } else {
            a == b
        }
    };
    (e.len() > r.len() && r.iter().zip(&e).all(|(a, b)| same(a, b))).then(|| e[r.len()].clone())
}

/// The program a process runs (`None` when it is gone or cannot be read).
#[cfg(target_os = "macos")]
fn process_exe(pid: i32) -> Option<PathBuf> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is PROC_PIDPATHINFO_MAXSIZE bytes, as proc_pidpath requires.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(PathBuf::from(std::ffi::OsString::from(
        String::from_utf8_lossy(&buf).into_owned(),
    )))
}

/// The program a process runs (`None` when it is gone or cannot be read).
#[cfg(target_os = "linux")]
fn process_exe(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

/// The program a process runs (`None` when it is gone or cannot be read):
/// `QueryFullProcessImageNameW` through the process table (a supervisor is
/// this user's process, so its full path reads).
#[cfg(windows)]
fn process_exe(pid: i32) -> Option<PathBuf> {
    let pid = u32::try_from(pid).ok()?;
    nanosb_platform::process::list_processes()
        .ok()?
        .into_iter()
        .find(|p| p.pid == pid)
        .map(|p| p.exe)
        .filter(|exe| exe.is_absolute())
}

/// The bundled helper's location: Tauri places `externalBin` sidecars next to
/// the app executable (`Contents/MacOS/` on macOS, beside the binary on Linux
/// and Windows).
/// Returns `None` when it is not there (a dev build without bundled
/// sidecars): then the app has no runtime folder of its own.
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
///    `$NANOSB_HOME/desktop/helper.spawn.lock`, re-probe (another app instance, the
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
        let checked = match &cfg.runtime_dir {
            Some(dir) => format!(
                "the app's runtime is not installed in {}; Repair installation puts it back",
                dir.display()
            ),
            None => format!(
                "checked NANOSB_RUNTIME_BIN, {} and PATH",
                cfg.nanosb_home.join("bin").join(RUNTIME_EXE).display()
            ),
        };
        return Err(StartFailure::fixed(ApiError::runtime_unavailable(format!(
            "no helper is listening on {} and {RUNTIME_BIN_NAME} was not found ({checked})",
            cfg.helper_socket.display(),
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

/// Resolve `nanosb-runtime`. Only consulted when no helper is running (a
/// running one is never replaced here).
///
/// 1. An explicit `NANOSB_RUNTIME_BIN` wins (development).
/// 2. With the app's runtime folder (`cfg.runtime_dir`): only
///    `<dir>/bin/nanosb-runtime`, never the CLI's `$NANOSB_HOME/bin` or `PATH`.
/// 3. Without one (a dev build without a bundle): `$NANOSB_HOME/bin`, then `PATH`.
fn resolve_runtime(cfg: &RuntimeCfg) -> Option<(PathBuf, RuntimeSource)> {
    if let Some(env) = cfg.runtime_bin_env.clone().filter(|p| is_executable(p)) {
        return Some((env, RuntimeSource::SpawnedInstalled));
    }
    if let Some(dir) = &cfg.runtime_dir {
        let own = dir.join("bin").join(RUNTIME_EXE);
        return is_executable(&own).then_some((own, RuntimeSource::SpawnedBundled));
    }
    std::iter::once(cfg.nanosb_home.join("bin").join(RUNTIME_EXE))
        .chain(
            cfg.path_env
                .iter()
                .flat_map(std::env::split_paths)
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| d.join(RUNTIME_EXE)),
        )
        .find(|p| is_executable(p))
        .map(|p| (p, RuntimeSource::SpawnedInstalled))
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
/// serving. Only a finished run is cached: one that was cut off by the timeout, or
/// that could not be started for now, is tried again next time.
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
    /// It ran to the end (`None`: no version, failed or is no program).
    Finished(Option<String>),
    /// Killed at the timeout, or not started until then: unknown for now, not cached.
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
    let deadline = std::time::Instant::now() + timeout;
    let mut child = match nanosb_platform::process::spawn_within(&mut cmd, timeout) {
        Ok(child) => child,
        Err(e) if nanosb_platform::process::is_for_now(&e) => return Err(()),
        Err(_) => return Ok(None),
    };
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
        return Err(());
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
        // (It may have been installed a moment ago.)
        let mut child = nanosb_platform::process::spawn_within(&mut cmd, VERSION_TIMEOUT)?;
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
