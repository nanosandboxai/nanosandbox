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

/// Spawns "start" a fake helper on the socket only after a delay, like a
/// real helper that takes a moment to bind.
#[derive(Default)]
struct SlowSpawner {
    calls: std::sync::atomic::AtomicUsize,
    started: std::sync::Arc<Mutex<Vec<FakeHelper>>>,
}

impl Spawner for SlowSpawner {
    fn spawn(&self, _exe: &Path, socket: &Path) -> io::Result<()> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let socket = socket.to_path_buf();
        let started = std::sync::Arc::clone(&self.started);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let h = FakeHelper::bind(socket, PROTOCOL_VERSION, "0.3.0-test");
            started.lock().unwrap().push(h);
        });
        Ok(())
    }
}

#[test]
fn concurrent_ensure_spawns_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("helper.sock");
    let bundled = executable(&dir.path().join("bundle/nanosb-runtime"));
    let cfg = cfg(dir.path(), &socket, Some(bundled));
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
