//! Tests for `runtime_mgr` (kept apart to keep the module under 600 lines).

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
    fn spawn(&self, exe: &Path, socket: &Path, _log: &Path) -> io::Result<SpawnedHelper> {
        self.calls
            .lock()
            .unwrap()
            .push((exe.to_path_buf(), socket.to_path_buf()));
        if self.start_fake {
            let h = FakeHelper::bind(socket.to_path_buf(), PROTOCOL_VERSION, "0.3.0-test");
            self.started.lock().unwrap().push(h);
        }
        Ok(SpawnedHelper::default())
    }
}

fn cfg(dir: &Path, socket: &Path, runtime_dir: Option<PathBuf>) -> RuntimeCfg {
    RuntimeCfg {
        helper_socket: socket.to_path_buf(),
        nanosb_home: dir.join("home"),
        runtime_bin_env: None,
        path_env: Some(OsString::new()),
        runtime_dir,
        probe_timeout: Duration::from_millis(500),
        spawn_wait: Duration::from_secs(3),
        version_of: version_file,
        preflight: |_, _| crate::preflight::Report::default(),
        running_sandboxes: |_| 0,
        versions_in_use: |_| Some(Vec::new()),
        free_bytes: |_| None,
        machine_problems: Vec::new,
        host_checks: || ("macOS 15.2 · arm64".into(), Vec::new()),
        file_checks: |_| Vec::new(),
    }
}

/// Test `version_of`: the contents of `<exe>.version`, if any.
fn version_file(exe: &Path) -> Option<String> {
    std::fs::read_to_string(exe.with_extension("version"))
        .ok()
        .map(|v| v.trim().to_string())
}

fn with_version(exe: PathBuf, version: &str) -> PathBuf {
    std::fs::write(exe.with_extension("version"), version).unwrap();
    exe
}

#[cfg(unix)]
fn executable_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A stand-in helper at `path` (`.exe` appended on Windows, where the helper
/// is looked up as `nanosb-runtime.exe`).
fn executable(path: &Path) -> PathBuf {
    #[cfg(windows)]
    let path = &path.with_extension("exe");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    executable_mode(path);
    path.to_path_buf()
}

/// The app's runtime folder `<dir>/rt` with its helper; returns the folder.
fn own_runtime(dir: &Path) -> PathBuf {
    let rt = dir.join("rt");
    executable(&rt.join("bin").join(RUNTIME_EXE));
    rt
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
    let rt = own_runtime(dir.path());
    let spawner = RecordingSpawner::default();
    let st = ensure_with(&cfg(dir.path(), h.path(), Some(rt)), &spawner).unwrap();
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
    let listener = nanosb_platform::local::LocalListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        let mut conn = listener.accept().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(conn.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let err = ProtocolError::new(ErrorCode::IncompatibleVersion, "client range");
        write_message(&mut conn, &Response::Error(err)).unwrap();
    });
    let rt = own_runtime(dir.path());
    let spawner = RecordingSpawner::default();
    let err = ensure_with(&cfg(dir.path(), &socket, Some(rt)), &spawner).unwrap_err();
    server.join().unwrap();
    assert_eq!(err.code, ApiErrorCode::RuntimeIncompatible, "{err:?}");
    assert!(spawner.calls.lock().unwrap().is_empty());
}

#[test]
fn spawns_the_apps_own_runtime_when_none_listening() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    let rt = own_runtime(dir.path());
    let bundled = rt.join("bin").join(RUNTIME_EXE);
    let spawner = RecordingSpawner {
        start_fake: true,
        ..Default::default()
    };
    let st = ensure_with(&cfg(dir.path(), &socket, Some(rt)), &spawner).unwrap();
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
fn with_the_apps_runtime_folder_only_its_helper_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    // The CLI's helper and one on PATH, both newer: never used.
    with_version(
        executable(&dir.path().join("home/bin/nanosb-runtime")),
        "9.0.0",
    );
    with_version(executable(&dir.path().join("path/nanosb-runtime")), "9.0.0");
    let rt = dir.path().join("rt");
    let mut c = cfg(dir.path(), &socket, Some(rt.clone()));
    c.path_env = Some(dir.path().join("path").into_os_string());
    // Not installed yet: nothing to start (no fallback to the CLI's files).
    assert_eq!(resolve_runtime(&c), None);
    let err = ensure_with(&c, &RecordingSpawner::default()).unwrap_err();
    assert!(
        err.message.contains(&format!(
            "the app's runtime is not installed in {}",
            rt.display()
        )),
        "{}",
        err.message
    );
    let own = with_version(executable(&rt.join("bin/nanosb-runtime")), "0.4.0");
    assert_eq!(
        resolve_runtime(&c),
        Some((own, RuntimeSource::SpawnedBundled))
    );
    // NANOSB_RUNTIME_BIN is explicit (development): it wins whatever its version.
    let env_bin = with_version(executable(&dir.path().join("env/nanosb-runtime")), "0.1.0");
    c.runtime_bin_env = Some(env_bin.clone());
    assert_eq!(
        resolve_runtime(&c),
        Some((env_bin, RuntimeSource::SpawnedInstalled))
    );
}

#[test]
fn a_running_helper_is_never_replaced_by_a_newer_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let h = FakeHelper::with_version("0.3.0");
    let rt = own_runtime(dir.path());
    with_version(rt.join("bin/nanosb-runtime"), "9.9.9");
    let spawner = RecordingSpawner::default();
    let st = ensure_with(&cfg(dir.path(), h.path(), Some(rt)), &spawner).unwrap();
    assert_eq!(st.source, RuntimeSource::Running);
    assert!(spawner.calls.lock().unwrap().is_empty());
    assert!(h.path().exists());
}

#[test]
fn an_older_helper_is_reported_outdated() {
    let dir = tempfile::tempdir().unwrap();
    let h = FakeHelper::with_version("0.0.1");
    let st = ensure_with(
        &cfg(dir.path(), h.path(), None),
        &RecordingSpawner::default(),
    )
    .unwrap();
    assert!(st.outdated, "{st:?}");
    assert!(st.compatible, "older but still compatible");
    assert_eq!(st.app_version, APP_VERSION);

    assert!(is_outdated("0.3.0", "0.3.1"));
    assert!(!is_outdated("0.3.1", "0.3.1"));
    assert!(!is_outdated("0.3.1-test", "0.3.1"));
    assert!(!is_outdated("0.4.0", "0.3.1"));
}

#[test]
fn version_line_is_parsed() {
    assert_eq!(
        parse_version_line("nanosb-runtime 0.3.1\n").as_deref(),
        Some("0.3.1")
    );
    assert_eq!(parse_version_line("nanosb-runtime: unknown command"), None);
    assert_eq!(parse_version_line(""), None);
}

/// `helper_version_of` runs `<exe> --version` (shell scripts stand in).
/// The runs here are given a deadline they never reach, so what is read
/// does not hang on how fast `sh` starts; the cut-off itself is
/// `a_version_run_that_times_out_is_not_a_result`.
#[cfg(unix)]
#[test]
fn version_is_read_from_the_helper() {
    let unreached = Duration::from_secs(3600);
    // A script that is not a helper prints nothing usable.
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("nanosb-runtime");
    std::fs::write(&fake, "#!/bin/sh\nexit 2\n").unwrap();
    executable_mode(&fake);
    assert_eq!(run_version(&fake, unreached), Ran::Finished(None));
    let good = dir.path().join("good/nanosb-runtime");
    std::fs::create_dir_all(good.parent().unwrap()).unwrap();
    std::fs::write(&good, "#!/bin/sh\necho nanosb-runtime 7.8.9\n").unwrap();
    executable_mode(&good);
    assert_eq!(
        run_version(&good, unreached),
        Ran::Finished(Some("7.8.9".into()))
    );
}

/// A `--version` run cut off by the timeout is "timed out", not "no
/// version", so `helper_version_of` does not cache it (a slow first run,
/// e.g. an anti-malware scan, is asked again at the next check).
#[cfg(unix)]
#[test]
fn a_version_run_that_times_out_is_not_a_result() {
    let dir = tempfile::tempdir().unwrap();
    let slow = dir.path().join("nanosb-runtime");
    std::fs::write(&slow, "#!/bin/sh\nexec sleep 30\n").unwrap();
    executable_mode(&slow);
    assert_eq!(
        run_version(&slow, Duration::from_millis(200)),
        Ran::TimedOut
    );
    assert_eq!(
        run_version(&dir.path().join("none"), VERSION_TIMEOUT),
        Ran::Finished(None),
        "cannot start: no version (not retried)"
    );
    assert!(VERSION_TIMEOUT >= Duration::from_secs(2));
}

/// A helper that was just installed can't be started while a handle that wrote it is
/// open (on Linux): it is waited for, and never taken for one without a version.
#[cfg(unix)]
#[test]
fn a_helper_that_is_still_being_written_is_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("nanosb-runtime");
    std::fs::write(&exe, "#!/bin/sh\necho nanosb-runtime 7.8.9\n").unwrap();
    executable_mode(&exe);
    let open = || std::fs::OpenOptions::new().append(true).open(&exe).unwrap();
    let writer = open();
    #[cfg(target_os = "linux")]
    assert_eq!(run_version(&exe, Duration::from_millis(100)), Ran::TimedOut);
    let written = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(writer);
    });
    assert_eq!(
        run_version(&exe, Duration::from_secs(3600)),
        Ran::Finished(Some("7.8.9".into()))
    );
    written.join().unwrap();
}

#[test]
fn without_a_runtime_folder_resolution_is_env_home_path() {
    // A dev build without a bundle.
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    let env_bin = executable(&dir.path().join("env/nanosb-runtime"));
    let home_bin = executable(&dir.path().join("home/bin/nanosb-runtime"));
    let path_bin = executable(&dir.path().join("path/nanosb-runtime"));
    let mut c = cfg(dir.path(), &socket, None);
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
    assert_eq!(resolve_runtime(&c), None);
}

#[test]
fn the_app_has_its_own_socket_and_spawn_lock() {
    assert_eq!(HELPER_SOCKET, "desktop/helper.sock");
    assert_eq!(SPAWN_LOCK_FILE, "desktop/helper.spawn.lock");
    let c = RuntimeCfg::from_env(None);
    assert_eq!(c.helper_socket, c.nanosb_home.join("desktop/helper.sock"));
    assert_ne!(
        c.helper_socket,
        c.nanosb_home.join(nanosb_protocol::HELPER_SOCKET_FILE),
        "never the shared helper.sock an older app or an SDK may serve"
    );
    // A spawn takes the lock under desktop/ (created as needed).
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("home/desktop/helper.sock");
    let spawner = RecordingSpawner {
        start_fake: true,
        ..Default::default()
    };
    let rt = own_runtime(dir.path());
    let c = cfg(dir.path(), &socket, Some(rt));
    ensure_with(&c, &spawner).unwrap();
    assert!(c.nanosb_home.join("desktop/helper.spawn.lock").exists());
    assert!(!c.nanosb_home.join("helper.spawn.lock").exists());
}

#[test]
fn the_runtime_folder_is_explicit_else_the_apps_version_folder() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let own = home.join("desktop/runtime").join(APP_VERSION);
    assert_eq!(
        choose_runtime_dir(None, true, &home),
        Some(RuntimeDir::Own(own.clone()))
    );
    // A dev build without a bundle: none (today's lookups).
    assert_eq!(choose_runtime_dir(None, false, &home), None);
    // An explicit NANOSB_RUNTIME_DIR naming an existing absolute folder wins.
    let mine = dir.path().join("mine");
    std::fs::create_dir_all(&mine).unwrap();
    for bundle in [true, false] {
        assert_eq!(
            choose_runtime_dir(Some(mine.as_os_str()), bundle, &home),
            Some(RuntimeDir::Explicit(mine.clone()))
        );
    }
    // One that does not count (relative, missing, empty) is ignored.
    for bad in ["relative/dir", "", "/nonexistent/nanosb-rt"] {
        assert_eq!(
            choose_runtime_dir(Some(std::ffi::OsStr::new(bad)), true, &home),
            Some(RuntimeDir::Own(own.clone()))
        );
    }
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

#[cfg(unix)]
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
    DetachedSpawner
        .spawn(&script, &socket, &dir.path().join("helper.log"))
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !out.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let args = std::fs::read_to_string(&out).unwrap();
    assert_eq!(args.trim(), format!("serve --socket {}", socket.display()));
}

/// Spawns "start" a fake helper on the socket only after a delay, like a
/// real helper that takes a moment to bind.
#[derive(Default)]
struct SlowSpawner {
    calls: std::sync::atomic::AtomicUsize,
    started: std::sync::Arc<Mutex<Vec<FakeHelper>>>,
}

impl Spawner for SlowSpawner {
    fn spawn(&self, _exe: &Path, socket: &Path, _log: &Path) -> io::Result<SpawnedHelper> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let socket = socket.to_path_buf();
        let started = std::sync::Arc::clone(&self.started);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let h = FakeHelper::bind(socket, PROTOCOL_VERSION, "0.3.0-test");
            started.lock().unwrap().push(h);
        });
        Ok(SpawnedHelper::default())
    }
}

#[test]
fn concurrent_ensure_spawns_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    let rt = own_runtime(dir.path());
    let cfg = cfg(dir.path(), &socket, Some(rt));
    let spawner = SlowSpawner::default();
    let results: Vec<_> = std::thread::scope(|s| {
        let a = s.spawn(|| ensure_with(&cfg, &spawner));
        let b = s.spawn(|| ensure_with(&cfg, &spawner));
        vec![a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(
        spawner.calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only one process/thread may spawn the helper"
    );
    let mut sources: Vec<_> = results
        .into_iter()
        .map(|r| r.expect("both callers reach the helper").source)
        .collect();
    sources.sort_by_key(|s| *s as u8);
    assert_eq!(
        sources,
        vec![RuntimeSource::Running, RuntimeSource::SpawnedBundled]
    );
}

#[test]
fn compatible_range_is_protocol_1x() {
    assert!(is_compatible("1.0.0"));
    assert!(is_compatible("1.7.2"));
    assert!(!is_compatible("2.0.0"));
    assert!(!is_compatible("2.1.0"));
    assert!(!is_compatible("0.9.0"));
}

/// A socket path of exactly `len` bytes under `dir`.
#[cfg(unix)]
fn socket_of_len(dir: &Path, len: usize) -> PathBuf {
    let base = dir.join("h");
    let pad = len - base.as_os_str().len() - "/helper.sock".len();
    dir.join(format!("h{}", "x".repeat(pad)))
        .join("helper.sock")
}

#[cfg(unix)]
#[test]
fn socket_path_too_long_is_reported_before_spawn() {
    let dir = tempfile::tempdir().unwrap();
    // Both platform limits (sun_path incl. NUL): macOS 104, Linux 108.
    for limit in [104, 108] {
        let fits = socket_of_len(dir.path(), limit - 1);
        assert_eq!(fits.as_os_str().len(), limit - 1);
        assert!(helper_diag::socket_path_error(&fits, limit).is_none());
        let long = socket_of_len(dir.path(), limit);
        let err = helper_diag::socket_path_error(&long, limit).expect("too long");
        assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
        assert!(
            err.message.starts_with(&format!(
                "NANOSB_HOME path is too long for a Unix socket ({limit} bytes, limit {limit}). \
                 Use a shorter NANOSB_HOME."
            )),
            "{}",
            err.message
        );
    }
    // ensure: no spawn, no lock file, even with a helper to spawn.
    let socket = socket_of_len(dir.path(), 188);
    let rt = own_runtime(dir.path());
    let spawner = RecordingSpawner {
        start_fake: true,
        ..Default::default()
    };
    let c = cfg(dir.path(), &socket, Some(rt));
    let err = ensure_with(&c, &spawner).unwrap_err();
    assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
    assert!(err.message.contains("(188 bytes, limit"), "{}", err.message);
    assert!(spawner.calls.lock().unwrap().is_empty());
    assert!(!c.nanosb_home.join(SPAWN_LOCK_FILE).exists());
}

/// A fake `nanosb-runtime` that prints `line` to stderr, then runs `then`.
/// Returns the runtime folder holding it.
#[cfg(unix)]
fn failing_helper(dir: &Path, line: &str, then: &str) -> PathBuf {
    let exe = dir.join("rt/bin/nanosb-runtime");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(
        &exe,
        format!("#!/bin/sh\necho starting >&2\necho '{line}' >&2\n{then}\n"),
    )
    .unwrap();
    executable_mode(&exe);
    dir.join("rt")
}

#[cfg(unix)]
#[test]
fn helper_stderr_tail_is_in_error() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    // An older spawn's output is not this spawn's error.
    let log = helper_diag::helper_log_path(&dir.path().join("home"));
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "an older failure\n").unwrap();

    // Exits at once: reported as soon as it exits, with its last line.
    let exe = failing_helper(
        dir.path(),
        "Error: path must be shorter than SUN_LEN",
        "exit 1",
    );
    let mut c = cfg(dir.path(), &socket, Some(exe));
    c.spawn_wait = Duration::from_secs(10);
    let started = std::time::Instant::now();
    let err = ensure_with(&c, &DetachedSpawner).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "an exit is reported without waiting out spawn_wait"
    );
    assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
    assert!(
        err.message
            .starts_with("Runtime helper exited: Error: path must be shorter than SUN_LEN."),
        "{}",
        err.message
    );
    assert!(
        err.message.contains(&log.display().to_string()),
        "{}",
        err.message
    );
    assert!(!err.message.contains("older failure"));

    // Keeps running without answering: the timeout quotes its last line.
    // The spawner returns once the helper has written it, so the wait
    // starts after the line is there however slow `sh` is to start.
    let exe = failing_helper(dir.path(), "waiting for the hypervisor", "sleep 30");
    let mut c = cfg(dir.path(), &socket, Some(exe));
    c.spawn_wait = Duration::from_millis(500);
    let spawner = SpokenSpawner::new("waiting for the hypervisor");
    let err = ensure_with(&c, &spawner).unwrap_err();
    spawner.kill();
    assert!(
        err.message.starts_with(
            "Runtime helper did not answer within 500 ms: waiting for the hypervisor."
        ),
        "{}",
        err.message
    );
}

/// [`DetachedSpawner`], returning only once the helper wrote `line` to its
/// log; [`Self::kill`] stops the helper.
#[cfg(unix)]
struct SpokenSpawner {
    line: &'static str,
    pid: Mutex<Option<i32>>,
}

#[cfg(unix)]
impl SpokenSpawner {
    fn new(line: &'static str) -> Self {
        Self {
            line,
            pid: Mutex::new(None),
        }
    }

    fn kill(&self) {
        if let Some(pid) = *self.pid.lock().unwrap() {
            // SAFETY: plain `kill(2)` of the helper this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

#[cfg(unix)]
impl Spawner for SpokenSpawner {
    fn spawn(&self, exe: &Path, socket: &Path, log: &Path) -> io::Result<SpawnedHelper> {
        let child = DetachedSpawner.spawn(exe, socket, log)?;
        *self.pid.lock().unwrap() = child.pid();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !std::fs::read_to_string(log).is_ok_and(|l| l.contains(self.line)) {
            assert!(child.exited().is_none(), "the helper exited early");
            assert!(
                std::time::Instant::now() < deadline,
                "the helper never wrote {:?}",
                self.line
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(child)
    }
}

/// The detached helper gets none of the app's other descriptors: a
/// listening socket that is not close-on-exec (a macOS socket between
/// `socket` and `fcntl`, while another thread spawns) is not handed to it.
#[cfg(target_os = "macos")]
#[test]
fn detached_helper_inherits_no_descriptors() {
    use std::os::fd::AsRawFd;
    let dir = tempfile::tempdir().unwrap();
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let fd = held.as_raw_fd();
    // SAFETY: flags of a descriptor this test owns.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        assert_ne!(flags, -1);
        assert_eq!(libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC), 0);
    }
    let exe = failing_helper(
        dir.path(),
        "checking",
        &format!(
            "if [ -e /dev/fd/{fd} ]; then echo 'inherited fd {fd}' >&2; \
             else echo 'no app descriptors' >&2; fi\nexit 0"
        ),
    )
    .join("bin/nanosb-runtime");
    let log = dir.path().join("helper.log");
    let child = DetachedSpawner
        .spawn(&exe, &dir.path().join("helper.sock"), &log)
        .unwrap();
    // Wait for the helper's exit (reaped by the spawner's thread).
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while child.exited().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the helper never exited"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = std::fs::read_to_string(&log).unwrap();
    assert!(out.contains("no app descriptors"), "{out}");
    drop(held);
}

/// Windows: the bundled helper is never started from the app's folder,
/// which holds none of the files the runtime loads beside itself: only the
/// one in the app's version folder (`<dir>\bin\nanosb-runtime.exe`) is.
#[cfg(windows)]
#[test]
fn the_bundled_sidecar_is_not_a_spawn_candidate_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    executable(&dir.path().join("app").join("nanosb-runtime"));
    let rt = dir.path().join("rt");
    std::fs::create_dir_all(&rt).unwrap();
    let c = cfg(
        dir.path(),
        &dir.path().join("helper.sock"),
        Some(rt.clone()),
    );
    assert_eq!(resolve_runtime(&c), None, "not installed yet");
    let own = executable(&rt.join("bin").join("nanosb-runtime"));
    assert_eq!(
        resolve_runtime(&c),
        Some((own, RuntimeSource::SpawnedBundled))
    );
}

/// Windows stand-in helper: a `.cmd` script (std runs it through `cmd.exe`)
/// with `body` as its lines, in an ASCII folder.
#[cfg(windows)]
fn cmd_helper(dir: &Path, name: &str, body: &str) -> PathBuf {
    let exe = dir.join(format!("{name}.cmd"));
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        &exe,
        format!("@echo off\r\n{}\r\n", body.replace('\n', "\r\n")),
    )
    .unwrap();
    exe
}

/// Windows: `helper_version_of` runs `<exe> --version` (console-less) and
/// reads its line; a program that fails gives none.
#[cfg(windows)]
#[test]
fn version_is_read_from_the_helper_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let bad = cmd_helper(&dir.path().join("bad"), "nanosb-runtime", "exit /b 2");
    assert_eq!(helper_version_of(&bad), None);
    let good = cmd_helper(
        &dir.path().join("good"),
        "nanosb-runtime",
        "echo nanosb-runtime 7.8.9",
    );
    assert_eq!(helper_version_of(&good).as_deref(), Some("7.8.9"));
}

/// Windows: the detached spawn reaches `serve --socket <path>` for a path
/// with spaces and non-ASCII characters, and the helper's stderr lands in
/// the log.
#[cfg(windows)]
#[test]
fn detached_spawner_runs_serve_with_the_socket_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("args.txt");
    let ps1 = dir.path().join("args.ps1");
    std::fs::write(
        &ps1,
        "[IO.File]::WriteAllText($env:NANOSB_TEST_ARGS_OUT + '.tmp', ($args -join '|'), \
         (New-Object Text.UTF8Encoding $false)); \
         Move-Item -Force ($env:NANOSB_TEST_ARGS_OUT + '.tmp') $env:NANOSB_TEST_ARGS_OUT\r\n",
    )
    .unwrap();
    let script = cmd_helper(
        &dir.path().join("bin"),
        "fake-runtime",
        &format!(
            "echo helper says hello 1>&2\npowershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*",
            ps1.display()
        ),
    );
    let socket = dir.path().join("Mé Ünï home").join("helper.sock");
    std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
    let log = dir.path().join("logs").join("helper.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::env::set_var("NANOSB_TEST_ARGS_OUT", &out);
    let helper = DetachedSpawner.spawn(&script, &socket, &log).unwrap();
    // It ends when it has written them. How long PowerShell takes to start says
    // nothing: over 30 s were seen in CI. The limit is only for one that hangs.
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let ended = loop {
        if let Some(how) = helper.exited() {
            break how;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the helper never ended"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let args = std::fs::read_to_string(&out).unwrap_or_else(|e| {
        let logged = std::fs::read_to_string(&log).unwrap_or_default();
        panic!("no arguments: {e}; the helper ended with {ended}: {logged}")
    });
    assert_eq!(
        args.trim(),
        format!("serve|--socket|{}", socket.display()),
        "the helper's arguments"
    );
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("helper says hello"), "{logged}");
}

/// Windows: a helper that exits at once is reported with its last stderr
/// line and the log's path; one that keeps running without answering is
/// reported at the timeout with its last line.
#[cfg(windows)]
#[test]
fn helper_stderr_tail_is_in_error_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    let log = helper_diag::helper_log_path(&dir.path().join("home"));
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "an older failure\n").unwrap();

    let exe = cmd_helper(
        &dir.path().join("exits"),
        "nanosb-runtime",
        "echo starting 1>&2\necho Error: WHP is not enabled 1>&2\nexit /b 1",
    );
    let mut c = cfg(dir.path(), &socket, None);
    c.runtime_bin_env = Some(exe);
    c.spawn_wait = Duration::from_secs(20);
    let started = std::time::Instant::now();
    let err = ensure_with(&c, &DetachedSpawner).unwrap_err();
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "an exit is reported without waiting out spawn_wait"
    );
    assert_eq!(err.code, crate::error::ApiErrorCode::RuntimeUnavailable);
    assert!(
        err.message
            .starts_with("Runtime helper exited: Error: WHP is not enabled."),
        "{}",
        err.message
    );
    assert!(
        err.message.contains(&log.display().to_string()),
        "{}",
        err.message
    );
    assert!(!err.message.contains("older failure"));

    let exe = cmd_helper(
        &dir.path().join("hangs"),
        "nanosb-runtime",
        "echo waiting for the hypervisor 1>&2\nping -n 4 127.0.0.1 >nul",
    );
    let mut c = cfg(dir.path(), &socket, None);
    c.runtime_bin_env = Some(exe);
    c.spawn_wait = Duration::from_millis(1500);
    let err = ensure_with(&c, &DetachedSpawner).unwrap_err();
    assert!(
        err.message.starts_with(
            "Runtime helper did not answer within 1500 ms: waiting for the hypervisor."
        ),
        "{}",
        err.message
    );
}

/// A running sandbox's version folder is recognised however its program
/// path is spelled: on Windows in another case, with or without the `\\?\`
/// prefix `canonicalize` adds; never a folder outside the root.
#[test]
fn a_supervisors_version_folder_is_found_however_its_path_is_spelled() {
    let root = Path::new(r"C:\Users\Me\.nanosandbox\desktop\runtime");
    for exe in [
        r"C:\Users\Me\.nanosandbox\desktop\runtime\0.3.1\bin\nanosb-runtime.exe",
        r"c:\users\me\.NANOSANDBOX\Desktop\Runtime\0.3.1\bin\nanosb-runtime.exe",
        r"\\?\C:\Users\Me\.nanosandbox\desktop\runtime\0.3.1\bin\nanosb-runtime.exe",
        r"C:/Users/Me/.nanosandbox/desktop/runtime/0.3.1/bin/nanosb-runtime.exe",
    ] {
        assert_eq!(
            version_under(root, Path::new(exe), true).as_deref(),
            Some("0.3.1"),
            "{exe}"
        );
    }
    let verbatim_root = Path::new(r"\\?\C:\Users\Me\.nanosandbox\desktop\runtime");
    assert_eq!(
        version_under(
            verbatim_root,
            Path::new(r"C:\Users\Me\.nanosandbox\desktop\runtime\0.4.0\bin\x.exe"),
            true
        )
        .as_deref(),
        Some("0.4.0")
    );
    assert_eq!(
        version_under(
            Path::new(r"\\?\UNC\srv\share\h\desktop\runtime"),
            Path::new(r"\\srv\share\h\desktop\runtime\0.4.0\bin\x.exe"),
            true
        )
        .as_deref(),
        Some("0.4.0")
    );
    // Elsewhere, or the root itself: not one of the app's folders.
    assert_eq!(
        version_under(
            root,
            Path::new(r"C:\Users\Me\.nanosandbox\bin\nanosb.exe"),
            true
        ),
        None
    );
    assert_eq!(version_under(root, root, true), None);
    // Unix: exact, case-sensitive components.
    let unix = Path::new("/h/.nanosandbox/desktop/runtime");
    assert_eq!(
        version_under(unix, &unix.join("0.3.1/bin/nanosb-runtime"), false).as_deref(),
        Some("0.3.1")
    );
    assert_eq!(
        version_under(
            unix,
            Path::new("/h/.NANOSANDBOX/desktop/runtime/0.3.1/bin/nanosb-runtime"),
            false
        ),
        None
    );
}

/// `version_of_exe` canonicalizes existing paths: a root reached through a
/// symlink still names the folder of a program under its real path.
#[cfg(unix)]
#[test]
fn version_of_exe_follows_links_to_the_real_folder() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real/desktop/runtime");
    let exe = real.join("0.3.1/bin/nanosb-runtime");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, "x").unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("real"), &link).unwrap();
    let root = link.join("desktop/runtime");
    assert_eq!(version_of_exe(&root, &exe).as_deref(), Some("0.3.1"));
}
