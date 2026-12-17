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

/// The app's runtime folder `<dir>/rt` with its helper; returns the folder.
fn own_runtime(dir: &Path) -> PathBuf {
    let rt = dir.join("rt");
    executable(&rt.join("bin/nanosb-runtime"));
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
    let bundled = rt.join("bin/nanosb-runtime");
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
    // A script that is not a helper prints nothing usable.
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("nanosb-runtime");
    std::fs::write(&fake, "#!/bin/sh\nexit 2\n").unwrap();
    executable_mode(&fake);
    assert_eq!(helper_version_of(&fake), None);
    let good = dir.path().join("good/nanosb-runtime");
    std::fs::create_dir_all(good.parent().unwrap()).unwrap();
    std::fs::write(&good, "#!/bin/sh\necho nanosb-runtime 7.8.9\n").unwrap();
    executable_mode(&good);
    assert_eq!(helper_version_of(&good).as_deref(), Some("7.8.9"));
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
fn socket_of_len(dir: &Path, len: usize) -> PathBuf {
    let base = dir.join("h");
    let pad = len - base.as_os_str().len() - "/helper.sock".len();
    dir.join(format!("h{}", "x".repeat(pad)))
        .join("helper.sock")
}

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
    let exe = failing_helper(dir.path(), "waiting for the hypervisor", "sleep 2");
    let mut c = cfg(dir.path(), &socket, Some(exe));
    c.spawn_wait = Duration::from_millis(500);
    let err = ensure_with(&c, &DetachedSpawner).unwrap_err();
    assert!(
        err.message.starts_with(
            "Runtime helper did not answer within 500 ms: waiting for the hypervisor."
        ),
        "{}",
        err.message
    );
}
