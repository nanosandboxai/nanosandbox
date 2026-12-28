//! Tests for `runtime_sup` with fake helpers (no real runtime, no real home).

use super::*;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nanosb_client::testserver::FakeHelper;
use nanosb_protocol::PROTOCOL_VERSION;

use crate::runtime_mgr::SpawnedHelper;

/// The helper's file name (`nanosb-runtime.exe` on Windows).
const HELPER: &str = crate::runtime_mgr::RUNTIME_EXE;
/// libkrunfw's place in a runtime folder and in the bundle's resources
/// alike (Windows keeps every support file in `bin\`).
#[cfg(unix)]
const FW: &str = "libs/libkrunfw.5.dylib";
#[cfg(windows)]
const FW: &str = "bin/libkrunfw.dll";

/// Mode 0755 (Unix; Windows has no exec bit).
fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    let _ = path;
}

/// What the next spawn does.
#[derive(Clone)]
enum Next {
    /// A fake helper reporting this version starts on the socket.
    Start(&'static str),
    /// It writes `line` to the helper log and exits.
    Fail(&'static str),
}

/// A spawner whose helpers are [`FakeHelper`]s the test can kill.
#[derive(Default)]
struct FakeSpawner {
    plan: Mutex<VecDeque<Next>>,
    spawned: Mutex<Vec<PathBuf>>,
    running: Arc<Mutex<Vec<FakeHelper>>>,
}

impl FakeSpawner {
    fn then(&self, next: Next) -> &Self {
        self.plan.lock().unwrap().push_back(next);
        self
    }
    fn spawns(&self) -> usize {
        self.spawned.lock().unwrap().len()
    }
    /// The helper dies (its socket goes away).
    fn kill_all(&self) {
        self.running.lock().unwrap().clear();
    }
}

impl Spawner for FakeSpawner {
    fn spawn(&self, exe: &Path, socket: &Path, log: &Path) -> io::Result<SpawnedHelper> {
        self.spawned.lock().unwrap().push(exe.to_path_buf());
        let spawned = SpawnedHelper::default();
        match self
            .plan
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Next::Start("0.4.0"))
        {
            Next::Start(v) => {
                let h = FakeHelper::bind(socket.to_path_buf(), PROTOCOL_VERSION, v);
                self.running.lock().unwrap().push(h);
                // The "child" is the fake helper: the pid the fake stopper serves.
                return Ok(SpawnedHelper::with_pid(FAKE_PID));
            }
            Next::Fail(line) => {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().append(true).open(log)?;
                writeln!(f, "{line}")?;
                spawned.mark_exited("exit status: 1".into());
            }
        }
        Ok(spawned)
    }
}

/// Stops by dropping the spawner's helpers, or an outside helper it holds.
/// The helper on the socket has pid `pid` (4242 by default); `others` is
/// what `other_clients` answers.
#[derive(Default)]
struct FakeStopper {
    calls: Mutex<usize>,
    running: Option<Arc<Mutex<Vec<FakeHelper>>>>,
    outside: Mutex<Option<FakeHelper>>,
    pid: Mutex<Option<i32>>,
    others: Option<usize>,
    /// `other_clients` calls (each an `lsof` run for real).
    counted: Mutex<usize>,
}

const FAKE_PID: i32 = 4242;

impl Stopper for FakeStopper {
    fn stop(&self, _socket: &Path) -> Result<(), ApiError> {
        *self.calls.lock().unwrap() += 1;
        if let Some(r) = &self.running {
            r.lock().unwrap().clear();
        }
        self.outside.lock().unwrap().take();
        Ok(())
    }
    fn serving_pid(&self, socket: &Path) -> Option<i32> {
        runtime_mgr::is_listening(socket, Duration::from_millis(200))
            .then(|| self.pid.lock().unwrap().unwrap_or(FAKE_PID))
    }
    fn other_clients(&self, _socket: &Path, _helper_pid: i32) -> Option<usize> {
        *self.counted.lock().unwrap() += 1;
        self.others
    }
}

#[derive(Default)]
struct RecHooks {
    states: Mutex<Vec<RuntimeState>>,
    updates: Mutex<Vec<RuntimeUpdate>>,
    restarted: Mutex<usize>,
    notices: Mutex<Vec<String>>,
    startups: Mutex<Vec<LaunchChecks>>,
}

impl Hooks for RecHooks {
    fn update(&self, u: &RuntimeUpdate) {
        self.updates.lock().unwrap().push(u.clone());
    }
    fn state(&self, s: &RuntimeState) {
        self.states.lock().unwrap().push(s.clone());
    }
    fn restarted(&self) {
        *self.restarted.lock().unwrap() += 1;
    }
    fn notice(&self, text: String) {
        self.notices.lock().unwrap().push(text);
    }
    fn startup(&self, checks: &LaunchChecks) {
        self.startups.lock().unwrap().push(checks.clone());
    }
}

impl RecHooks {
    fn states(&self) -> Vec<RuntimeState> {
        self.states.lock().unwrap().clone()
    }
}

/// Test `version_of`: `<exe>.version`, if any.
fn version_file(exe: &Path) -> Option<String> {
    std::fs::read_to_string(exe.with_extension("version"))
        .ok()
        .map(|v| v.trim().to_string())
}

fn executable(path: &Path, version: Option<&str>) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    make_executable(path);
    if let Some(v) = version {
        std::fs::write(path.with_extension("version"), v).unwrap();
    }
    path.to_path_buf()
}

/// `<home>/desktop/runtime/0.4.0`: the app's version folder in [`cfg`].
fn own_dir(dir: &Path) -> PathBuf {
    dir.join("home/desktop/runtime/0.4.0")
}

/// A config on `dir` whose only helper is the app's own, already installed
/// in [`own_dir`] (0.4.0).
fn cfg(dir: &Path) -> RuntimeCfg {
    let rt = own_dir(dir);
    executable(&rt.join("bin").join(HELPER), Some("0.4.0"));
    RuntimeCfg {
        helper_socket: dir.join("home/desktop/helper.sock"),
        nanosb_home: dir.join("home"),
        runtime_bin_env: None,
        path_env: Some(OsString::new()),
        runtime_dir: Some(rt),
        probe_timeout: Duration::from_millis(300),
        spawn_wait: Duration::from_millis(400),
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

fn deps<'a>(s: &'a FakeSpawner, st: &'a FakeStopper, h: &'a RecHooks) -> Deps<'a> {
    Deps {
        spawner: s,
        stopper: st,
        hooks: h,
    }
}

#[test]
fn backoff_is_1_2_5_10_then_every_30_s() {
    let secs: Vec<u64> = (1..=7).map(|n| backoff_delay(n).as_secs()).collect();
    assert_eq!(secs, vec![1, 2, 5, 10, 30, 30, 30]);
}

#[test]
fn the_first_check_starts_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    assert_eq!(mon.state(), RuntimeState::Starting);
    assert_eq!(mon.check(&deps(&sp, &st, &hooks)), HEALTH_INTERVAL);
    assert_eq!(mon.state(), RuntimeState::Running);
    assert_eq!(sp.spawns(), 1);
    assert_eq!(hooks.states(), vec![RuntimeState::Running]);
    assert_eq!(
        *hooks.restarted.lock().unwrap(),
        0,
        "a first start is no restart"
    );
    assert_eq!(mon.status().unwrap().runtime_version, "0.4.0");
    // Healthy: the next pings spawn nothing (the helper is now one that
    // was already `Running`: one update, then none).
    mon.check(&deps(&sp, &st, &hooks));
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(sp.spawns(), 1);
    assert_eq!(
        hooks.updates.lock().unwrap().len(),
        2,
        "unchanged status is not re-emitted"
    );
    assert_eq!(hooks.states(), vec![RuntimeState::Running]);
}

#[test]
fn a_dying_helper_is_restarted_and_the_watchers_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    sp.kill_all();
    assert_eq!(mon.check(&d), HEALTH_INTERVAL);
    assert_eq!(sp.spawns(), 2);
    assert_eq!(
        hooks.states(),
        vec![
            RuntimeState::Running,
            RuntimeState::Restarting { attempt: 1 },
            RuntimeState::Running
        ]
    );
    assert_eq!(*hooks.restarted.lock().unwrap(), 1);
}

#[test]
fn failed_restarts_back_off_then_need_attention_with_the_log_line() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let d = deps(&sp, &st, &hooks);
    sp.then(Next::Start("0.4.0"));
    for _ in 0..5 {
        sp.then(Next::Fail("Error: hv_vm_create failed"));
    }
    sp.then(Next::Start("0.4.0"));
    mon.check(&d);
    sp.kill_all();
    let delays: Vec<u64> = (0..5).map(|_| mon.check(&d).as_secs()).collect();
    assert_eq!(delays, vec![1, 2, 5, 10, 30]);
    let states = hooks.states();
    assert_eq!(
        &states[..4],
        &[
            RuntimeState::Running,
            RuntimeState::Restarting { attempt: 1 },
            RuntimeState::Restarting { attempt: 2 },
            RuntimeState::Restarting { attempt: 3 },
        ]
    );
    let RuntimeState::NeedsAttention { reason, log_line } = mon.state() else {
        panic!("needs attention after 3 failed attempts: {states:?}")
    };
    assert_eq!(reason, "Runtime helper exited: Error: hv_vm_create failed.");
    assert_eq!(log_line.as_deref(), Some("Error: hv_vm_create failed"));
    // Background retries keep the banner up (no flapping back to Restarting).
    assert_eq!(states.len(), 5, "{states:?}");
    // Calls fail at once with the reason, without waiting.
    let t = Instant::now();
    assert!(mon.wait_ready(CALL_WAIT).is_none());
    assert!(t.elapsed() < Duration::from_secs(1));
    assert_eq!(mon.unavailable().message, reason);
    // It recovers by itself.
    assert_eq!(mon.check(&d), HEALTH_INTERVAL);
    assert_eq!(mon.state(), RuntimeState::Running);
    assert_eq!(*hooks.restarted.lock().unwrap(), 1);
}

#[test]
fn nothing_to_start_needs_attention_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.runtime_dir = None;
    let mon = RuntimeMonitor::new(c);
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert!(
        matches!(mon.state(), RuntimeState::NeedsAttention { ref reason, .. } if reason.contains("nanosb-runtime was not found")),
        "{:?}",
        mon.state()
    );
}

#[test]
fn at_launch_an_older_helper_is_replaced_even_while_sandboxes_run() {
    // D3: the first start after an app update; sandboxes keep running on
    // their own supervisors.
    for running in [0usize, 2] {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg(dir.path());
        c.running_sandboxes = if running == 0 {
            |_: &Path| 0
        } else {
            |_: &Path| 2
        };
        let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
        let mon = RuntimeMonitor::new(c);
        let sp = FakeSpawner::default();
        let st = FakeStopper {
            outside: Mutex::new(Some(old)),
            ..FakeStopper::default()
        };
        let hooks = RecHooks::default();
        mon.check(&deps(&sp, &st, &hooks));
        let status = mon.status().unwrap();
        assert_eq!(*st.calls.lock().unwrap(), 1, "{running} running");
        assert_eq!(sp.spawns(), 1);
        assert_eq!(status.runtime_version, "0.4.0");
        assert_eq!(status.source, RuntimeSource::SpawnedBundled);
        assert_eq!(mon.state(), RuntimeState::Running);
        assert_eq!(mon.startup().phase, LaunchPhase::Ready);
    }
}

/// A monitor past its launch (its own 0.4.0 helper answered), whose socket
/// another front end then took over with an older helper.
fn launched_then_older_helper(c: RuntimeCfg) -> (RuntimeMonitor, FakeSpawner, FakeStopper) {
    let socket = c.helper_socket.clone();
    let mon = RuntimeMonitor::new(c);
    let sp = FakeSpawner::default();
    let hooks = RecHooks::default();
    mon.check(&deps(&sp, &FakeStopper::default(), &hooks));
    assert_eq!(mon.startup().phase, LaunchPhase::Ready);
    sp.kill_all();
    let old = FakeHelper::bind(socket, PROTOCOL_VERSION, "0.3.1");
    let st = FakeStopper {
        outside: Mutex::new(Some(old)),
        ..FakeStopper::default()
    };
    (mon, sp, st)
}

#[test]
fn after_launch_an_older_helper_is_replaced_only_while_no_sandbox_runs() {
    for (running, replaced) in [(0usize, true), (2, false)] {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cfg(dir.path());
        c.running_sandboxes = if running == 0 {
            |_: &Path| 0
        } else {
            |_: &Path| 2
        };
        let (mon, sp, st) = launched_then_older_helper(c);
        let hooks = RecHooks::default();
        mon.check(&deps(&sp, &st, &hooks));
        let status = mon.status().unwrap();
        if replaced {
            assert_eq!(*st.calls.lock().unwrap(), 1);
            assert_eq!(sp.spawns(), 2);
            assert_eq!(status.runtime_version, "0.4.0");
        } else {
            assert_eq!(
                *st.calls.lock().unwrap(),
                0,
                "never stopped while sandboxes run"
            );
            assert_eq!(sp.spawns(), 1);
            assert_eq!(status.runtime_version, "0.3.1");
            assert_eq!(status.source, RuntimeSource::Running);
        }
        assert_eq!(mon.state(), RuntimeState::Running);
    }
}

#[test]
fn a_sandbox_started_just_before_the_replacement_keeps_the_helper() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTS: AtomicUsize = AtomicUsize::new(0);
    static ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    // After launch: idle at the first count, busy at the recount under the
    // spawn lock.
    c.running_sandboxes = |_| {
        if !ARMED.load(Ordering::SeqCst) {
            return 0;
        }
        usize::from(COUNTS.fetch_add(1, Ordering::SeqCst) > 0)
    };
    let (mon, sp, st) = launched_then_older_helper(c);
    ARMED.store(true, Ordering::SeqCst);
    let hooks = RecHooks::default();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(*st.calls.lock().unwrap(), 0, "recounted before signalling");
    assert_eq!(mon.status().unwrap().runtime_version, "0.3.1");
}

#[test]
fn a_helper_as_new_as_the_installed_one_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(dir.path());
    let _same = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.4.0");
    let mon = RuntimeMonitor::new(c);
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(*st.calls.lock().unwrap(), 0);
    assert_eq!(sp.spawns(), 0);
}

#[test]
fn restart_stops_and_starts_the_helper() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        running: Some(Arc::clone(&sp.running)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    let status = mon.restart(&d).unwrap();
    assert_eq!(*st.calls.lock().unwrap(), 1);
    assert_eq!(sp.spawns(), 2);
    assert_eq!(status.source, RuntimeSource::SpawnedBundled);
    assert_eq!(
        hooks.states(),
        vec![
            RuntimeState::Running,
            RuntimeState::Restarting { attempt: 1 },
            RuntimeState::Running
        ]
    );
    assert_eq!(*hooks.restarted.lock().unwrap(), 1);
}

#[test]
fn calls_wait_for_a_restart_instead_of_failing() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.spawn_wait = Duration::from_secs(5);
    let mon = RuntimeMonitor::new(c);
    let sp = SlowSpawner::default();
    let st = FakeStopper::default();
    let hooks = RecHooks::default();
    std::thread::scope(|s| {
        let (mon, sp, st, hooks) = (&mon, &sp, &st, &hooks);
        let checker = s.spawn(move || {
            mon.check(&Deps {
                spawner: sp,
                stopper: st,
                hooks,
            })
        });
        // A call arriving while it starts waits for it.
        let t = Instant::now();
        let status = mon.wait_ready(CALL_WAIT).expect("ready once started");
        assert!(t.elapsed() >= Duration::from_millis(200), "it waited");
        assert_eq!(status.runtime_version, "0.3.0-test");
        checker.join().unwrap();
    });
    // And a stale status: `recheck` waits for a fresh check.
    let mon2 = RuntimeMonitor::new(cfg(dir.path()));
    assert!(mon2.recheck(Duration::from_millis(100)).is_none());
}

/// Starts a fake helper only after 300 ms.
#[derive(Default)]
struct SlowSpawner {
    started: Arc<Mutex<Vec<FakeHelper>>>,
}

impl Spawner for SlowSpawner {
    fn spawn(&self, _exe: &Path, socket: &Path, _log: &Path) -> io::Result<SpawnedHelper> {
        let socket = socket.to_path_buf();
        let started = Arc::clone(&self.started);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let h = FakeHelper::bind(socket, PROTOCOL_VERSION, "0.3.0-test");
            started.lock().unwrap().push(h);
        });
        Ok(SpawnedHelper::default())
    }
}

#[test]
fn repair_without_a_bundle_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let err = mon.repair(&deps(&sp, &st, &hooks)).unwrap_err();
    assert!(
        err.message.contains("no bundled runtime"),
        "{}",
        err.message
    );
}

/// The real stop path keeps a sandbox's supervisor alive: a fake helper (a
/// Python process serving the socket) starts a "supervisor" in its own
/// session, as `run_supervisor` does with `setsid`; stopping the helper
/// signals only the helper's pid.
#[cfg(unix)]
#[test]
fn supervisors_survive_a_helper_restart() {
    use crate::helper_stop::SignalStopper;
    if std::process::Command::new("python3")
        .arg("-V")
        .output()
        .is_err()
    {
        eprintln!("skipped: python3 is not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("h.sock");
    let pidfile = dir.path().join("supervisor.pid");
    let script = r#"
import os, socket, subprocess, sys
sock, pidfile = sys.argv[1], sys.argv[2]
sup = subprocess.Popen(["sleep", "30"], start_new_session=True)
with open(pidfile + ".tmp", "w") as f: f.write(str(sup.pid))
os.rename(pidfile + ".tmp", pidfile)
s = socket.socket(socket.AF_UNIX); s.bind(sock); s.listen(8)
while True:
    c, _ = s.accept(); c.close()
"#;
    let mut helper = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(&socket)
        .arg(&pidfile)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    // (The socket is there before it is served.)
    let served = || std::os::unix::net::UnixStream::connect(&socket).is_ok();
    while !(pidfile.exists() && served()) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let sup: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(
        crate::helper_stop::peer_pid(&socket).unwrap(),
        helper.id() as i32
    );

    SignalStopper.stop(&socket).unwrap();
    let status = helper.wait().unwrap();
    assert!(!status.success(), "the helper was stopped: {status}");
    // SAFETY: kill(pid, 0) only checks the pid this test started.
    assert_eq!(unsafe { libc::kill(sup, 0) }, 0, "the supervisor survived");
    // Clean up the process this test started.
    unsafe { libc::kill(sup, libc::SIGKILL) };
}

// ---- Quit policy (decision R1) ----

/// A monitor that started its own helper (a fake one), with `running` sandboxes.
fn started(dir: &Path, running: fn(&Path) -> usize) -> (RuntimeMonitor, FakeSpawner) {
    let mut c = cfg(dir);
    c.running_sandboxes = running;
    let mon = RuntimeMonitor::new(c);
    let sp = FakeSpawner::default();
    let st = FakeStopper::default();
    let hooks = RecHooks::default();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(sp.spawns(), 1);
    (mon, sp)
}

fn stopper_for(sp: &FakeSpawner, others: Option<usize>) -> FakeStopper {
    FakeStopper {
        running: Some(Arc::clone(&sp.running)),
        others,
        ..FakeStopper::default()
    }
}

#[test]
fn quit_stops_the_helper_the_app_started_when_nothing_uses_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, Some(0));
    assert!(mon.info(&st, false).started_by_app);
    assert_eq!(mon.quit(&st), QuitOutcome::Stopped);
    assert_eq!(*st.calls.lock().unwrap(), 1);
    assert!(sp.running.lock().unwrap().is_empty(), "the helper is gone");
    // Quitting twice does nothing more, and supervision has ended: a
    // check no longer starts a helper.
    assert_eq!(mon.quit(&st), QuitOutcome::Left("already quit".into()));
    let hooks = RecHooks::default();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(sp.spawns(), 1, "no restart after quit");
    assert!(mon.restart(&deps(&sp, &st, &hooks)).is_err());
    let stop = AtomicBool::new(false);
    mon.run(&deps(&sp, &st, &hooks), &stop); // returns at once
}

#[test]
fn quit_leaves_a_helper_the_app_did_not_start() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(dir.path());
    let outside = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.4.0");
    let mon = RuntimeMonitor::new(c);
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        others: Some(0),
        outside: Mutex::new(Some(outside)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(sp.spawns(), 0, "reused");
    assert!(!mon.info(&st, false).started_by_app);
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("this app did not start it".into())
    );
    assert_eq!(*st.calls.lock().unwrap(), 0);
}

#[test]
fn quit_leaves_the_helper_while_a_sandbox_runs() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 2);
    let st = stopper_for(&sp, Some(0));
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("2 sandbox(es) running".into())
    );
    assert_eq!(*st.calls.lock().unwrap(), 0);
}

#[test]
fn quit_leaves_the_helper_when_another_client_is_connected_or_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, Some(1));
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("1 other client(s) connected".into())
    );
    assert_eq!(*st.calls.lock().unwrap(), 0);

    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, None);
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("cannot tell whether other clients use it".into())
    );
    assert_eq!(*st.calls.lock().unwrap(), 0);
}

#[test]
fn quit_leaves_a_helper_that_replaced_the_apps_own() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, Some(0));
    // Another front end's helper now serves the socket (a different pid).
    *st.pid.lock().unwrap() = Some(777);
    assert!(!mon.info(&st, false).started_by_app);
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("another helper (pid 777) serves the socket now".into())
    );
    assert_eq!(*st.calls.lock().unwrap(), 0);
}

#[test]
fn quit_does_not_wait_for_a_long_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, Some(0));
    let _op = mon.ops.lock().unwrap(); // a restart in progress
    let t = Instant::now();
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("a start or restart is in progress".into())
    );
    assert!(t.elapsed() >= QUIT_WAIT && t.elapsed() < QUIT_WAIT * 2);
    assert_eq!(*st.calls.lock().unwrap(), 0);
}

#[test]
fn info_reports_the_last_restart_and_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 3);
    let st = stopper_for(&sp, Some(0));
    let info = mon.info(&st, false);
    assert_eq!(info.state, RuntimeState::Running);
    assert_eq!(info.last_restart_ms, None, "a first start is no restart");
    assert_eq!(info.spawned, Some(RuntimeSource::SpawnedBundled));
    assert_eq!(info.running_sandboxes, 3);
    assert!(!info.can_repair, "no bundle in this config");
    assert_eq!(
        info.runtime_dir,
        Some(own_dir(dir.path()).display().to_string())
    );
    assert_eq!(info.runtime_dir_version.as_deref(), Some("0.4.0"));
    assert!(
        info.helper_log.ends_with("helper.log"),
        "{}",
        info.helper_log
    );
    let hooks = RecHooks::default();
    mon.restart(&deps(&sp, &st, &hooks)).unwrap();
    let info = mon.info(&st, false);
    assert!(info.last_restart_ms.is_some_and(|ms| ms > 0));
    assert!(
        info.started_by_app,
        "the restarted helper is the app's own too"
    );
}

#[test]
fn a_helper_without_a_known_child_pid_is_not_owned() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.spawn_wait = Duration::from_secs(5);
    let mon = RuntimeMonitor::new(c);
    // SlowSpawner reports no pid: the app cannot tell its child serves.
    let sp = SlowSpawner::default();
    let st = FakeStopper {
        others: Some(0),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    mon.check(&Deps {
        spawner: &sp,
        stopper: &st,
        hooks: &hooks,
    });
    assert_eq!(mon.state(), RuntimeState::Running);
    assert!(!mon.info(&st, false).started_by_app);
    assert_eq!(
        mon.quit(&st),
        QuitOutcome::Left("this app did not start it".into())
    );
}

/// `version_of` reading `v=<version>` from the script itself, so a copied
/// helper reports the version it was copied with.
fn version_in_body(exe: &Path) -> Option<String> {
    std::fs::read_to_string(exe)
        .ok()?
        .lines()
        .find_map(|l| l.strip_prefix("v=").map(str::to_string))
}

/// A bundle under `dir/app` whose helper reports 0.4.0 ([`version_in_body`]).
fn app_bundle(dir: &Path) -> Bundle {
    let put = |p: &Path, body: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
        make_executable(p);
    };
    let layout = crate::bundled::Layout::HOST;
    let bundle = Bundle {
        helper: dir.join("app").join(HELPER),
        sidecar_dir: dir.join("app"),
        resources: dir.join("res"),
        layout,
    };
    put(&bundle.helper, "#!/bin/sh\nv=0.4.0\n");
    put(&dir.join("res").join(FW), "fw-new");
    if layout == crate::bundled::Layout::Windows {
        put(&dir.join("app/gvproxy.exe"), "gvproxy");
        for f in ["krun.dll", "krun-init", "exec-agent"] {
            put(&dir.join("res/bin").join(f), f);
        }
    } else {
        put(&dir.join("app/gvproxy"), "gvproxy");
        put(&dir.join("res/guest-bin/exec-agent"), "agent");
    }
    bundle
}

/// [`cfg`] with an empty version folder (as made at launch), the CLI's own
/// runtime in `$NANOSB_HOME/bin`, and versions read from the scripts.
fn launch_cfg(dir: &Path) -> RuntimeCfg {
    let mut c = cfg(dir);
    c.version_of = version_in_body;
    let rt = own_dir(dir);
    std::fs::remove_dir_all(&rt).unwrap();
    std::fs::create_dir_all(&rt).unwrap();
    executable(&c.nanosb_home.join("bin").join(HELPER), Some("9.9.9"));
    std::fs::create_dir_all(c.nanosb_home.join(FW).parent().unwrap()).unwrap();
    std::fs::write(c.nanosb_home.join(FW), "fw-cli").unwrap();
    c
}

/// The CLI's files are exactly as [`launch_cfg`] left them.
fn assert_cli_untouched(home: &Path) {
    assert_eq!(
        std::fs::read_to_string(home.join("bin").join(HELPER)).unwrap(),
        "#!/bin/sh\n"
    );
    assert_eq!(std::fs::read_to_string(home.join(FW)).unwrap(), "fw-cli");
    assert!(!home.join("guest-bin").exists());
    assert!(!home.join("entitlements.plist").exists());
}

#[test]
fn the_launch_installs_the_bundle_into_its_version_folder_and_starts_it() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let (home, rt) = (c.nanosb_home.clone(), own_dir(dir.path()));
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert!(bundled::is_complete(&rt));
    assert_eq!(std::fs::read_to_string(rt.join(FW)).unwrap(), "fw-new");
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        &[rt.join("bin").join(HELPER)],
        "the app's own helper, never the CLI's"
    );
    assert_eq!(mon.status().unwrap().source, RuntimeSource::SpawnedBundled);
    assert_cli_untouched(&home);
    let info = mon.info(&st, false);
    assert_eq!(info.runtime_dir, Some(rt.display().to_string()));
    assert_eq!(info.runtime_dir_version.as_deref(), Some("0.4.0"));
    assert!(info.can_repair);
}

#[test]
fn a_failed_install_needs_attention_and_never_uses_the_clis_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.free_bytes = |_| Some(1024); // the disk is full
    let home = c.nanosb_home.clone();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    assert_eq!(sp.spawns(), 0);
    assert!(
        matches!(mon.state(), RuntimeState::NeedsAttention { ref reason, .. } if reason.contains("not enough disk space")),
        "{:?}",
        mon.state()
    );
    // The startup screen stops at the install, the later steps wait.
    let l = mon.startup();
    assert_eq!(l.steps[1].status, LaunchStepStatus::Failed);
    assert!(
        l.steps[1]
            .detail
            .starts_with("Could not copy the runtime to "),
        "{:?}",
        l.steps[1]
    );
    assert_eq!(l.steps[2].status, LaunchStepStatus::Skipped);
    let notices = hooks.notices.lock().unwrap().clone();
    assert!(
        notices.iter().any(
            |n| n.starts_with("Could not install the runtime 0.4.0 into ")
                && n.contains("not enough disk space")
        ),
        "{notices:?}"
    );
    // Tried again at the next check (said once).
    mon.check(&d);
    assert_eq!(hooks.notices.lock().unwrap().len(), notices.len());
    assert_eq!(sp.spawns(), 0);
    assert_cli_untouched(&home);
}

#[test]
fn repair_copies_the_version_folder_again_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let (home, rt) = (c.nanosb_home.clone(), own_dir(dir.path()));
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        running: Some(Arc::clone(&sp.running)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    // Damaged after the install: the launch check would not notice the
    // contents, Repair copies everything again.
    std::fs::write(rt.join(FW), "zzzzzz").unwrap();
    let status = mon.repair(&d).unwrap();
    assert_eq!(status.source, RuntimeSource::SpawnedBundled);
    assert_eq!(std::fs::read_to_string(rt.join(FW)).unwrap(), "fw-new");
    assert_eq!(*st.calls.lock().unwrap(), 1, "restarted");
    assert_cli_untouched(&home);
}

#[test]
fn other_versions_are_pruned_once_the_apps_helper_answers_and_nothing_runs() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static RUNNING: AtomicUsize = AtomicUsize::new(1);
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.running_sandboxes = |_| RUNNING.load(Ordering::SeqCst);
    // The running sandbox's supervisor runs from the 0.3.1 folder.
    c.versions_in_use = |_| Some(vec!["0.3.1".into()]);
    let root = c.nanosb_home.join("desktop/runtime");
    // The previous app version's folder; its helper still serves.
    let previous = root.join("0.3.1");
    executable(&previous.join("bin").join(HELPER), None);
    let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        outside: Mutex::new(Some(old)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    // A sandbox runs: at launch the app's 0.4.0 helper replaces the 0.3.1
    // one (D3), but the 0.3.1 folder stays (the sandbox may run from it).
    mon.check(&d);
    assert_eq!(mon.status().unwrap().runtime_version, "0.4.0");
    assert!(previous.is_dir());
    assert!(own_dir(dir.path()).is_dir(), "installed beside it");
    // Nothing runs: the 0.3.1 folder goes.
    RUNNING.store(0, Ordering::SeqCst);
    mon.check(&d);
    assert_eq!(mon.status().unwrap().runtime_version, "0.4.0");
    assert!(!previous.exists());
    assert!(bundled::is_complete(&own_dir(dir.path())));
}

#[test]
fn nothing_is_pruned_while_a_sandbox_runs_or_another_version_answers() {
    let dir = tempfile::tempdir().unwrap();
    // The app's version answers, but a sandbox runs whose supervisor cannot
    // be read (it may run from an older folder).
    let mut c = launch_cfg(dir.path());
    c.running_sandboxes = |_| 1;
    c.versions_in_use = |_| None;
    let previous = c.nanosb_home.join("desktop/runtime/0.3.1");
    std::fs::create_dir_all(&previous).unwrap();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(mon.status().unwrap().runtime_version, "0.4.0");
    assert!(previous.is_dir());
    // Nothing runs, but the helper answering is another version.
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let previous = c.nanosb_home.join("desktop/runtime/0.3.1");
    std::fs::create_dir_all(&previous).unwrap();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Start("0.3.1"));
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(mon.status().unwrap().runtime_version, "0.3.1");
    assert!(previous.is_dir(), "never the folder a helper may run from");
}

#[test]
fn info_reuses_the_client_count_unless_asked_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, Some(2));
    assert_eq!(mon.info(&st, false).other_clients, Some(2));
    assert_eq!(mon.info(&st, false).other_clients, Some(2));
    assert_eq!(
        *st.counted.lock().unwrap(),
        1,
        "counted once within CLIENTS_CACHE"
    );
    assert_eq!(mon.info(&st, true).other_clients, Some(2));
    assert_eq!(*st.counted.lock().unwrap(), 2, "a confirm counts again");
    // Another helper serves now: its count is not the old one's.
    *st.pid.lock().unwrap() = Some(777);
    mon.info(&st, false);
    assert_eq!(*st.counted.lock().unwrap(), 3);
}

#[test]
fn info_counts_no_clients_when_nothing_serves_and_none_when_it_cannot_tell() {
    let dir = tempfile::tempdir().unwrap();
    let (mon, sp) = started(dir.path(), |_| 0);
    let st = stopper_for(&sp, None);
    assert_eq!(
        mon.info(&st, true).other_clients,
        None,
        "cannot tell (Linux)"
    );
    sp.kill_all();
    assert_eq!(mon.info(&st, true).other_clients, Some(0), "nothing serves");
}

// ── The startup screen's steps (crate::launch) ─────────────────────────

fn step_statuses(c: &LaunchChecks) -> Vec<LaunchStepStatus> {
    c.steps.iter().map(|s| s.status).collect()
}

const ALL_DONE: [LaunchStepStatus; 5] = [LaunchStepStatus::Done; 5];

#[test]
fn a_first_launch_runs_every_step_in_the_open_with_install_progress() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.reason, LaunchReason::FirstLaunch);
    assert!(l.shows_at_once());
    assert_eq!(l.phase, LaunchPhase::Ready);
    assert_eq!(step_statuses(&l), ALL_DONE);
    assert_eq!(l.version, "0.4.0");
    assert!(l.can_repair);
    assert_eq!(l.platform.as_deref(), Some("macOS 15.2 · arm64"));
    assert!(
        l.steps[1].detail.starts_with("Copied 1 MB to "),
        "{:?}",
        l.steps[1]
    );
    assert!(l.steps[1].detail.ends_with("desktop/runtime/0.4.0"));
    assert_eq!(l.steps[3].detail, "Answering on desktop/helper.sock");
    // Sent as it ran: the install's bar moved, and the last one is Ready.
    let sent = hooks.startups.lock().unwrap().clone();
    assert!(sent.iter().any(|c| c.steps[1].progress.is_some()));
    assert!(sent
        .iter()
        .any(|c| c.steps[0].status == LaunchStepStatus::Running));
    assert_eq!(sent.last().unwrap(), &l);
    assert_eq!(mon.state(), RuntimeState::Running);
    // Later checks are health checks: no more steps sent.
    let n = sent.len();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(hooks.startups.lock().unwrap().len(), n);
}

#[test]
fn an_update_names_the_older_version_and_the_running_sandboxes() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.running_sandboxes = |_| 2;
    std::fs::create_dir_all(c.nanosb_home.join("desktop/runtime/0.3.2")).unwrap();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.reason, LaunchReason::Update);
    assert_eq!(l.previous_version.as_deref(), Some("0.3.2"));
    assert_eq!(l.running_sandboxes, 2);
}

#[test]
fn an_installed_runtime_is_a_normal_launch_that_never_shows_the_screen() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let rt = own_dir(dir.path());
    let bundle = app_bundle(dir.path());
    bundled::install(&bundle, &rt, "0.4.0", false, &|_| None, &|_, _| {}).unwrap();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.reason, LaunchReason::Launch);
    assert_eq!(l.phase, LaunchPhase::Ready);
    assert!(!l.shows_at_once());
    assert_eq!(l.steps[1].detail, "Already installed");
    assert_eq!(step_statuses(&l), ALL_DONE);
}

#[test]
fn a_failed_host_check_stops_before_the_install_and_needs_attention() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.host_checks = || {
        let probe_free = nanosb_host::doctor::kvm(nanosb_host::doctor::Kvm::NoAccess).unwrap();
        ("Linux 6.8.0 · x86_64".into(), vec![probe_free])
    };
    let rt = own_dir(dir.path());
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.phase, LaunchPhase::Failed);
    assert_eq!(
        step_statuses(&l),
        [
            LaunchStepStatus::Failed,
            LaunchStepStatus::Skipped,
            LaunchStepStatus::Skipped,
            LaunchStepStatus::Skipped,
            LaunchStepStatus::Skipped
        ]
    );
    assert_eq!(
        l.steps[0].command.as_deref(),
        Some("sudo usermod -aG kvm $USER")
    );
    assert_eq!(l.steps[4].detail, crate::launch::WAITING);
    assert_eq!(sp.spawns(), 0, "nothing started");
    assert!(!bundled::is_complete(&rt), "nothing installed");
    assert!(matches!(
        mon.state(),
        RuntimeState::NeedsAttention { ref reason, .. } if reason.contains("/dev/kvm")
    ));
    // A background re-run with the same outcome sends nothing.
    let n = hooks.startups.lock().unwrap().len();
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(hooks.startups.lock().unwrap().len(), n);
    // Check again re-runs it in the open.
    mon.retry_startup();
    mon.check(&deps(&sp, &st, &hooks));
    assert!(hooks.startups.lock().unwrap().len() > n + 1);
    assert_eq!(mon.startup().phase, LaunchPhase::Failed);
    assert_eq!(
        mon.startup()
            .log
            .iter()
            .filter(|l| *l == "Checking again")
            .count(),
        1
    );
}

static FILES_BROKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[test]
fn broken_runtime_files_offer_repair_and_check_again_recovers() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.file_checks = |_| {
        if FILES_BROKEN.load(Ordering::SeqCst) {
            vec![nanosb_host::doctor::exec_agent(
                std::path::Path::new("/nowhere"),
                &nanosb_host::doctor::Search {
                    guest_bin: Some("/nowhere/guest-bin".into()),
                    ..Default::default()
                },
            )]
        } else {
            Vec::new()
        }
    };
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.phase, LaunchPhase::Failed);
    assert_eq!(l.steps[2].status, LaunchStepStatus::Failed);
    assert!(l.steps[2].repair);
    assert_eq!(l.steps[2].fix.as_deref(), Some("Repair the installation."));
    assert!(l.steps[2].detail.contains("exec-agent is missing"));
    assert_eq!(sp.spawns(), 0);

    FILES_BROKEN.store(false, Ordering::SeqCst);
    mon.retry_startup();
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.phase, LaunchPhase::Ready, "{l:?}");
    assert_eq!(step_statuses(&l), ALL_DONE);
    assert_eq!(mon.state(), RuntimeState::Running);
    assert_eq!(sp.spawns(), 1);
}

#[test]
fn a_helper_that_will_not_start_fails_the_start_step() {
    let dir = tempfile::tempdir().unwrap();
    let mon = RuntimeMonitor::new(cfg(dir.path()));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Fail("boom: hv_vm_create failed"));
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.phase, LaunchPhase::Failed);
    assert_eq!(
        l.steps[1].detail,
        "Not needed: this build has no bundled runtime"
    );
    assert_eq!(l.steps[3].status, LaunchStepStatus::Failed);
    assert!(!l.steps[3].detail.is_empty());
    assert_eq!(l.steps[4].status, LaunchStepStatus::Skipped);
    // The background retry starts it: the outcome changed, so it is sent.
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(mon.startup().phase, LaunchPhase::Ready);
    assert_eq!(
        hooks.startups.lock().unwrap().last().unwrap().phase,
        LaunchPhase::Ready
    );
}

#[test]
fn the_data_step_warns_about_an_older_cli_installation() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let cli_name = if cfg!(windows) {
        "nanosb.exe"
    } else {
        "nanosb"
    };
    let cli = executable(&c.nanosb_home.join("bin").join(cli_name), None);
    std::fs::write(&cli, "#!/bin/sh\nv=0.3.0\n").unwrap();
    std::fs::create_dir_all(c.nanosb_home.join("sandboxes/a")).unwrap();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    let l = mon.startup();
    assert_eq!(l.phase, LaunchPhase::Ready, "a warning is not a failure");
    assert_eq!(l.steps[4].status, LaunchStepStatus::Warning);
    assert!(
        l.steps[4].detail.contains("The nanosb command (0.3.0)"),
        "{:?}",
        l.steps[4]
    );
}

#[test]
fn only_the_folders_running_sandboxes_use_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = launch_cfg(dir.path());
    c.running_sandboxes = |_| 2;
    // One sandbox on 0.3.1, one on the app's own 0.4.0; 0.3.0 and 0.2.9 unused.
    c.versions_in_use = |_| Some(vec!["0.3.1".into(), "0.4.0".into()]);
    let root = c.nanosb_home.join("desktop/runtime");
    for v in ["0.2.9", "0.3.0", "0.3.1"] {
        std::fs::create_dir_all(root.join(v)).unwrap();
    }
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(mon.status().unwrap().runtime_version, "0.4.0");
    assert!(root.join("0.3.1").is_dir(), "a running sandbox uses it");
    assert!(!root.join("0.3.0").exists());
    assert!(!root.join("0.2.9").exists());
    assert!(bundled::is_complete(&own_dir(dir.path())));
}

#[test]
fn a_supervisor_program_path_names_its_version_folder() {
    let root = Path::new("/h/.nanosandbox/desktop/runtime");
    assert_eq!(
        runtime_mgr::version_of_exe(root, &root.join("0.3.1/bin/nanosb-runtime")).as_deref(),
        Some("0.3.1")
    );
    // The CLI's own install, or anything else: not one of the app's folders.
    assert_eq!(
        runtime_mgr::version_of_exe(root, Path::new("/h/.nanosandbox/bin/nanosb")),
        None
    );
}

#[test]
fn versions_in_use_reads_each_running_supervisor() {
    use nanosb_host::supervisor::{SandboxState, SupervisorState};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let me = std::process::id() as i32;
    let write = |name: &str, state: SandboxState, pid: Option<i32>| {
        let d = home.join("sandboxes").join(name);
        std::fs::create_dir_all(&d).unwrap();
        let s = SupervisorState {
            sandbox_name: name.into(),
            state,
            pid: Some(me),
            exit_code: None,
            started_at: "2026-12-16T00:00:00Z".into(),
            config_hash: String::new(),
            exited_at_ms: None,
            supervisor_pid: pid,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: true,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        std::fs::write(d.join("state.json"), serde_json::to_vec(&s).unwrap()).unwrap();
    };
    write("a", SandboxState::Running, Some(me));
    write("gone", SandboxState::Stopped, Some(1));
    let root = bundled::runtime_root(home);
    let exe = root.join("0.3.1/bin/nanosb-runtime");
    let versions = runtime_mgr::versions_in_use_with(home, |_| Some(exe.clone()));
    // "a" runs (its supervisor pid is this process); "gone" stopped.
    assert_eq!(versions, Some(vec!["0.3.1".to_string()]));
    // A supervisor whose program cannot be read: nothing may go.
    assert_eq!(runtime_mgr::versions_in_use_with(home, |_| None), None);
    // The real lookup reads this process's program (the test binary, not
    // one of the app's folders): readable, so Some, and nothing in use.
    assert_eq!(runtime_mgr::versions_in_use(home), Some(Vec::new()));
    // No sandboxes folder: nothing in use.
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(
        runtime_mgr::versions_in_use_with(empty.path(), |_| None),
        Some(Vec::new())
    );
}

#[test]
fn failed_machine_checks_are_runtime_file_problems() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.machine_problems = || {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        assert_eq!(
            CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            0,
            "read once"
        );
        vec![crate::preflight::Problem {
            problem: "Windows Hypervisor Platform: not enabled.".into(),
            fix: "Turn it on.".into(),
        }]
    };
    let mon = RuntimeMonitor::new(c);
    for _ in 0..2 {
        let files = mon.files();
        assert_eq!(files.problems[0].file, crate::preflight::MACHINE_FILE);
        assert!(files.blocks(false).is_some());
    }
}

/// `--self-check`'s monitor: an older helper found serving is never
/// stopped; the app's runtime, installed beside it, waits for its restart
/// (`update_pending`, said once), and nothing is pruned meanwhile.
#[test]
fn without_replace_running_an_older_helper_keeps_serving() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let previous = c.nanosb_home.join("desktop/runtime/0.3.1");
    executable(&previous.join("bin").join(HELPER), None);
    let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
    let mon = RuntimeMonitor::new(c)
        .with_bundle(Some(app_bundle(dir.path())))
        .with_replace_running(false);
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    assert_eq!(*st.calls.lock().unwrap(), 0, "never stopped");
    assert_eq!(sp.spawns(), 0);
    assert_eq!(mon.status().unwrap().runtime_version, "0.3.1");
    assert!(
        mon.update_pending(),
        "the app's runtime waits for a restart"
    );
    assert!(
        bundled::is_complete(&own_dir(dir.path())),
        "installed beside it"
    );
    assert!(previous.is_dir(), "not pruned under its helper");
    mon.check(&d);
    let notices = hooks.notices.lock().unwrap().clone();
    assert_eq!(
        notices
            .iter()
            .filter(|n| n.starts_with("The runtime 0.4.0 is installed."))
            .count(),
        1,
        "{notices:?}"
    );
    drop(old);
}

/// Only a helper this app started after an install prunes the other
/// versions: a helper found serving that already reports the app's version
/// predates the install (its folder may have been the one replaced) and
/// never does; once the app's own helper answers, the other versions go.
#[test]
fn a_helper_from_before_the_install_never_prunes() {
    let dir = tempfile::tempdir().unwrap();
    let c = launch_cfg(dir.path());
    let previous = c.nanosb_home.join("desktop/runtime/0.3.1");
    std::fs::create_dir_all(previous.join("bin")).unwrap();
    // A helper of the app's version already serves (another app instance's,
    // started before this launch's install).
    let other = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.4.0");
    let mon = RuntimeMonitor::new(c).with_bundle(Some(app_bundle(dir.path())));
    let sp = FakeSpawner::default();
    let st = FakeStopper::default();
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    assert!(bundled::is_complete(&own_dir(dir.path())));
    assert_eq!(*st.calls.lock().unwrap(), 0, "never stopped");
    assert_eq!(sp.spawns(), 0);
    assert!(previous.is_dir(), "kept: the helper predates the install");
    mon.check(&d);
    assert!(previous.is_dir());
    // That helper exits; the app starts its own, which prunes.
    drop(other);
    mon.check(&d);
    assert_eq!(sp.spawns(), 1);
    assert!(!previous.exists(), "pruned once a fresh helper answers");
}
