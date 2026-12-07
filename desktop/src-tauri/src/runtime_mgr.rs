//! Find, probe and (if needed) start the `nanosb-runtime` helper.
//!
//! Spec §4.1 / §10: one helper per `$NANOSB_HOME`, shared by every front end.
//! A helper that already answers `hello` is reused as-is — even when its
//! protocol is out of range, in which case it is reported incompatible and
//! **never** replaced or killed. Only when nothing is listening is a helper
//! spawned, detached (`setsid`) so it outlives the app.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use ts_rs::TS;

use crate::dto::RuntimeUpdate;
use crate::error::{ApiError, ApiErrorCode};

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
}

/// Starts a helper. Injected so tests can record spawns instead of running one.
pub trait Spawner {
    fn spawn(&self, exe: &Path, socket: &Path) -> io::Result<()>;
}

/// The helper executable name (Tauri `externalBin` / installed name).
pub const RUNTIME_BIN_NAME: &str = "nanosb-runtime";

/// Lowest protocol version this app speaks (inclusive).
pub const PROTOCOL_MIN: &str = "1.0.0";
/// First protocol version this app does **not** speak (exclusive).
pub const PROTOCOL_MAX_EXCLUSIVE: &str = "2.0.0";

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const SPAWN_WAIT: Duration = Duration::from_secs(3);
const SPAWN_POLL: Duration = Duration::from_millis(50);

impl RuntimeCfg {
    /// The real configuration: `$NANOSB_HOME/helper.sock`, `NANOSB_RUNTIME_BIN`,
    /// `PATH`, and the app's bundled helper (`bundled`, if resolved).
    pub fn from_env(bundled: Option<PathBuf>) -> Self {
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
        }
    }
}

/// The bundled helper's location: Tauri places `externalBin` sidecars next to
/// the app executable (`Contents/MacOS/` on macOS, beside the binary on Linux).
/// Returns `None` when it is not there (e.g. a dev build without Task 12's
/// bundling), so resolution falls through to `RuntimeUnavailable`.
pub fn bundled_runtime_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.join(RUNTIME_BIN_NAME);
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
///
/// 1. A helper answering `hello` on `cfg.helper_socket` is reused (`Running`),
///    compatible or not — it is never replaced.
/// 2. A socket that accepts but does not answer is reported unavailable, not
///    replaced (spawning would unlink another client's socket).
/// 3. Only when nothing is listening: resolve `nanosb-runtime`, spawn it
///    detached and wait up to `cfg.spawn_wait` for `hello`.
pub fn ensure_with(cfg: &RuntimeCfg, spawner: &dyn Spawner) -> Result<RuntimeStatus, ApiError> {
    let resolved = resolve_runtime(cfg);
    let exe = resolved.as_ref().map(|(p, _)| p.clone());
    match probe(&cfg.helper_socket, cfg.probe_timeout) {
        Probe::Hello(h) => return Ok(status(cfg, h, RuntimeSource::Running, exe)),
        Probe::Refused(why) => {
            return Err(ApiError::new(
                ApiErrorCode::RuntimeIncompatible,
                format!(
                    "the helper on {} refused this app's protocol range: {why}",
                    cfg.helper_socket.display()
                ),
            ))
        }
        Probe::Listening(why) => {
            return Err(ApiError::runtime_unavailable(format!(
                "a helper is listening on {} but did not complete hello: {why}",
                cfg.helper_socket.display()
            )))
        }
        Probe::Absent => {}
    }

    let Some((exe, source)) = resolved else {
        return Err(ApiError::runtime_unavailable(format!(
            "no helper is listening on {} and {RUNTIME_BIN_NAME} was not found \
             (checked NANOSB_RUNTIME_BIN, {}, PATH, and the app bundle)",
            cfg.helper_socket.display(),
            cfg.nanosb_home.join("bin").join(RUNTIME_BIN_NAME).display()
        )));
    };
    spawner.spawn(&exe, &cfg.helper_socket).map_err(|e| {
        ApiError::runtime_unavailable(format!("failed to start {}: {e}", exe.display()))
    })?;

    let deadline = std::time::Instant::now() + cfg.spawn_wait;
    loop {
        if let Probe::Hello(h) = probe(&cfg.helper_socket, cfg.probe_timeout) {
            return Ok(status(cfg, h, source, Some(exe)));
        }
        if std::time::Instant::now() >= deadline {
            return Err(ApiError::runtime_unavailable(format!(
                "started {} but it did not answer on {} within {} ms",
                exe.display(),
                cfg.helper_socket.display(),
                cfg.spawn_wait.as_millis()
            )));
        }
        std::thread::sleep(SPAWN_POLL);
    }
}

/// The executable used to spawn sandbox supervisors
/// (`<exe> __supervise …`): the resolved helper, else `nanosb-runtime` on `PATH`.
pub fn supervisor_exe(status: &RuntimeStatus) -> PathBuf {
    status
        .runtime_exe
        .clone()
        .unwrap_or_else(|| PathBuf::from(RUNTIME_BIN_NAME))
}

/// Serializes [`ensure`] calls (two concurrent spawns would make the second
/// helper unlink the first's socket) and remembers the last result so status
/// changes can be broadcast once (`app://runtime`).
pub struct RuntimeMonitor {
    cfg: RuntimeCfg,
    last: Mutex<Option<RuntimeUpdate>>,
}

impl RuntimeMonitor {
    pub fn new(cfg: RuntimeCfg) -> Self {
        Self {
            cfg,
            last: Mutex::new(None),
        }
    }

    /// [`ensure`] and call `emit` iff the outcome differs from the last one.
    pub fn refresh(&self, emit: impl FnOnce(&RuntimeUpdate)) -> Result<RuntimeStatus, ApiError> {
        self.refresh_with(&DetachedSpawner, emit)
    }

    /// [`RuntimeMonitor::refresh`] with an injected [`Spawner`].
    pub fn refresh_with(
        &self,
        spawner: &dyn Spawner,
        emit: impl FnOnce(&RuntimeUpdate),
    ) -> Result<RuntimeStatus, ApiError> {
        // A panic while holding the lock leaves only a cached value behind;
        // the next refresh overwrites it, so recover from poisoning.
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        let result = ensure_with(&self.cfg, spawner);
        let update = RuntimeUpdate::from(&result);
        if last.as_ref() != Some(&update) {
            emit(&update);
            *last = Some(update);
        }
        result
    }
}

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

fn status(
    cfg: &RuntimeCfg,
    h: nanosb_protocol::HelloResponse,
    source: RuntimeSource,
    runtime_exe: Option<PathBuf>,
) -> RuntimeStatus {
    RuntimeStatus {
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
fn resolve_runtime(cfg: &RuntimeCfg) -> Option<(PathBuf, RuntimeSource)> {
    let installed = cfg
        .runtime_bin_env
        .iter()
        .cloned()
        .chain(std::iter::once(
            cfg.nanosb_home.join("bin").join(RUNTIME_BIN_NAME),
        ))
        .chain(
            cfg.path_env
                .iter()
                .flat_map(std::env::split_paths)
                .filter(|d| !d.as_os_str().is_empty())
                .map(|d| d.join(RUNTIME_BIN_NAME)),
        )
        .find(|p| is_executable(p))
        .map(|p| (p, RuntimeSource::SpawnedInstalled));
    installed.or_else(|| {
        cfg.bundled
            .clone()
            .filter(|p| is_executable(p))
            .map(|p| (p, RuntimeSource::SpawnedBundled))
    })
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Spawns `exe serve --socket <socket>` in a new session (`setsid`) so the
/// helper outlives the app and is not hit by the app's terminal signals.
pub struct DetachedSpawner;

impl Spawner for DetachedSpawner {
    fn spawn(&self, exe: &Path, socket: &Path) -> io::Result<()> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let mut cmd = Command::new(exe);
        cmd.arg("serve")
            .arg("--socket")
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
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
        let mut child = cmd.spawn()?;
        // Reap it if it exits while the app runs; after the app quits it is
        // re-parented to init.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_client::testserver::FakeHelper;
    use nanosb_protocol::PROTOCOL_VERSION;

    /// Records spawns; optionally "starts" a fake helper on the socket.
    #[derive(Default)]
    struct RecordingSpawner {
        calls: Mutex<Vec<(PathBuf, PathBuf)>>,
        start_fake: bool,
        started: Mutex<Vec<FakeHelper>>,
    }

    impl Spawner for RecordingSpawner {
        fn spawn(&self, exe: &Path, socket: &Path) -> io::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push((exe.to_path_buf(), socket.to_path_buf()));
            if self.start_fake {
                let h = FakeHelper::bind(socket.to_path_buf(), PROTOCOL_VERSION, "0.3.0-test");
                self.started.lock().unwrap().push(h);
            }
            Ok(())
        }
    }

    fn cfg(dir: &Path, socket: &Path, bundled: Option<PathBuf>) -> RuntimeCfg {
        RuntimeCfg {
            helper_socket: socket.to_path_buf(),
            nanosb_home: dir.join("home"),
            runtime_bin_env: None,
            path_env: Some(OsString::new()),
            bundled,
            probe_timeout: Duration::from_millis(500),
            spawn_wait: Duration::from_secs(3),
        }
    }

    fn executable_mode(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn executable(path: &Path) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        executable_mode(path);
        path.to_path_buf()
    }

    #[test]
    fn reuses_running_compatible_helper() {
        let dir = tempfile::tempdir().unwrap();
        let h = FakeHelper::with_version("0.3.0");
        let spawner = RecordingSpawner::default();
        let st = ensure_with(&cfg(dir.path(), h.path(), None), &spawner).unwrap();
        assert_eq!(st.source, RuntimeSource::Running);
        assert!(st.compatible);
        assert_eq!(st.runtime_version, "0.3.0");
        assert_eq!(st.protocol_version, PROTOCOL_VERSION);
        assert!(spawner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn incompatible_helper_is_reported_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let h = FakeHelper::with_protocol("2.1.0", "9.0.0");
        let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
        let spawner = RecordingSpawner::default();
        let st = ensure_with(&cfg(dir.path(), h.path(), Some(bundled)), &spawner).unwrap();
        assert!(!st.compatible);
        assert_eq!(st.protocol_version, "2.1.0");
        assert_eq!(st.runtime_version, "9.0.0");
        assert_eq!(st.source, RuntimeSource::Running);
        assert_eq!(spawner.calls.lock().unwrap().len(), 0);
        assert!(h.path().exists(), "the other client's socket must survive");
    }

    #[test]
    fn helper_refusing_hello_is_incompatible_not_replaced() {
        use nanosb_protocol::{write_message, ErrorCode, ProtocolError, Response};
        use std::io::BufRead;
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(conn.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            let err = ProtocolError::new(ErrorCode::IncompatibleVersion, "client range");
            write_message(&mut conn, &Response::Error(err)).unwrap();
        });
        let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
        let spawner = RecordingSpawner::default();
        let err = ensure_with(&cfg(dir.path(), &socket, Some(bundled)), &spawner).unwrap_err();
        server.join().unwrap();
        assert_eq!(err.code, ApiErrorCode::RuntimeIncompatible, "{err:?}");
        assert!(spawner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn spawns_bundled_when_none_listening() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
        let spawner = RecordingSpawner {
            start_fake: true,
            ..Default::default()
        };
        let st = ensure_with(&cfg(dir.path(), &socket, Some(bundled.clone())), &spawner).unwrap();
        let calls = spawner.calls.lock().unwrap().clone();
        assert_eq!(calls, vec![(bundled.clone(), socket.clone())]);
        assert_eq!(st.source, RuntimeSource::SpawnedBundled);
        assert!(st.compatible);
        assert_eq!(st.runtime_exe.as_deref(), Some(bundled.as_path()));
        assert_eq!(supervisor_exe(&st), bundled);
    }

    #[test]
    fn capabilities_are_exposed() {
        let dir = tempfile::tempdir().unwrap();
        let h = FakeHelper::start();
        let st = ensure_with(
            &cfg(dir.path(), h.path(), None),
            &RecordingSpawner::default(),
        )
        .unwrap();
        assert!(st.capabilities.iter().any(|c| c == "lifecycle"), "{st:?}");
    }

    #[test]
    fn installed_runtime_wins_over_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
        let installed = executable(&dir.path().join("home/bin/nanosb-runtime"));
        let spawner = RecordingSpawner {
            start_fake: true,
            ..Default::default()
        };
        let st = ensure_with(&cfg(dir.path(), &socket, Some(bundled)), &spawner).unwrap();
        assert_eq!(st.source, RuntimeSource::SpawnedInstalled);
        assert_eq!(spawner.calls.lock().unwrap()[0].0, installed);
    }

    #[test]
    fn resolution_order_is_env_home_path_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let env_bin = executable(&dir.path().join("env/nanosb-runtime"));
        let home_bin = executable(&dir.path().join("home/bin/nanosb-runtime"));
        let path_bin = executable(&dir.path().join("path/nanosb-runtime"));
        let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
        let mut c = cfg(dir.path(), &socket, Some(bundled.clone()));
        c.runtime_bin_env = Some(env_bin.clone());
        c.path_env = Some(dir.path().join("path").into_os_string());
        assert_eq!(
            resolve_runtime(&c),
            Some((env_bin, RuntimeSource::SpawnedInstalled))
        );
        c.runtime_bin_env = None;
        assert_eq!(
            resolve_runtime(&c),
            Some((home_bin.clone(), RuntimeSource::SpawnedInstalled))
        );
        std::fs::remove_file(&home_bin).unwrap();
        assert_eq!(
            resolve_runtime(&c),
            Some((path_bin.clone(), RuntimeSource::SpawnedInstalled))
        );
        std::fs::remove_file(&path_bin).unwrap();
        assert_eq!(
            resolve_runtime(&c),
            Some((bundled, RuntimeSource::SpawnedBundled))
        );
        c.bundled = None;
        assert_eq!(resolve_runtime(&c), None);
    }

    #[test]
    fn nothing_listening_and_nothing_installed_is_runtime_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let spawner = RecordingSpawner::default();
        let err = ensure_with(&cfg(dir.path(), &socket, None), &spawner).unwrap_err();
        assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
        assert!(spawner.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn monitor_emits_only_on_status_change() {
        let dir = tempfile::tempdir().unwrap();
        let h = FakeHelper::with_version("0.3.0");
        let mon = RuntimeMonitor::new(cfg(dir.path(), h.path(), None));
        let spawner = RecordingSpawner::default();
        let mut emitted = Vec::new();
        mon.refresh_with(&spawner, |u| emitted.push(u.clone()))
            .unwrap();
        mon.refresh_with(&spawner, |u| emitted.push(u.clone()))
            .unwrap();
        assert_eq!(emitted.len(), 1, "unchanged status must not re-emit");
        drop(h);
        let err = mon
            .refresh_with(&spawner, |u| emitted.push(u.clone()))
            .unwrap_err();
        assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
        assert_eq!(emitted.len(), 2);
        assert!(emitted[1].status.is_none() && emitted[1].error.is_some());
    }

    #[test]
    fn detached_spawner_runs_serve_with_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("args");
        let script = dir.path().join("fake-runtime");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" > {}.tmp && mv {0}.tmp {0}\n",
                out.display()
            ),
        )
        .unwrap();
        executable_mode(&script);
        let socket = dir.path().join("helper.sock");
        DetachedSpawner.spawn(&script, &socket).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !out.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let args = std::fs::read_to_string(&out).unwrap();
        assert_eq!(args.trim(), format!("serve --socket {}", socket.display()));
    }

    #[test]
    fn compatible_range_is_protocol_1x() {
        assert!(is_compatible("1.0.0"));
        assert!(is_compatible("1.7.2"));
        assert!(!is_compatible("2.0.0"));
        assert!(!is_compatible("2.1.0"));
        assert!(!is_compatible("0.9.0"));
    }
}
