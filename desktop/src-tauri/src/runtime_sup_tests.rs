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
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    if let Some(v) = version {
        std::fs::write(path.with_extension("version"), v).unwrap();
    }
    path.to_path_buf()
}

/// A config on `dir` whose only helper is `<dir>/bundle/nanosb-runtime` (0.4.0).
fn cfg(dir: &Path) -> RuntimeCfg {
    let bundled = executable(&dir.join("bundle/nanosb-runtime"), Some("0.4.0"));
    RuntimeCfg {
        helper_socket: dir.join("helper.sock"),
        nanosb_home: dir.join("home"),
        runtime_bin_env: None,
        path_env: Some(OsString::new()),
        bundled: Some(bundled),
        probe_timeout: Duration::from_millis(300),
        spawn_wait: Duration::from_millis(400),
        version_of: version_file,
        preflight: |_, _| crate::preflight::Report::default(),
        running_sandboxes: |_| 0,
        free_bytes: |_| None,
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
    c.bundled = None;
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
fn an_older_helper_is_replaced_only_while_no_sandbox_runs() {
    for (running, replaced) in [(0usize, true), (2, false)] {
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
        if replaced {
            assert_eq!(*st.calls.lock().unwrap(), 1);
            assert_eq!(sp.spawns(), 1);
            assert_eq!(status.runtime_version, "0.4.0");
            assert_eq!(status.source, RuntimeSource::SpawnedBundled);
        } else {
            assert_eq!(
                *st.calls.lock().unwrap(),
                0,
                "never stopped while sandboxes run"
            );
            assert_eq!(sp.spawns(), 0);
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
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    // Idle at the first count, busy at the recount under the spawn lock.
    c.running_sandboxes = |_| usize::from(COUNTS.fetch_add(1, Ordering::SeqCst) > 0);
    let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
    let mon = RuntimeMonitor::new(c);
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        outside: Mutex::new(Some(old)),
        ..FakeStopper::default()
    };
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

/// A bundle under `dir` (helper 0.4.0, as [`cfg`]'s) and an older install in
/// `home`.
fn bundle_and_old_install(dir: &Path, home: &Path) -> Bundle {
    let sidecars = dir.join("bundle");
    let res = dir.join("res");
    std::fs::create_dir_all(res.join("libs")).unwrap();
    std::fs::write(res.join("libs/libkrunfw.5.dylib"), "fw-new").unwrap();
    std::fs::create_dir_all(home.join("libs")).unwrap();
    std::fs::write(home.join("libs/libkrunfw.5.dylib"), "fw-old").unwrap();
    executable(&home.join("bin/nanosb-runtime"), Some("0.3.1"));
    Bundle {
        helper: sidecars.join("nanosb-runtime"),
        sidecar_dir: sidecars,
        resources: res,
    }
}

#[test]
fn an_update_is_committed_once_the_new_helper_answers() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(dir.path());
    let lib = c.nanosb_home.join("libs/libkrunfw.5.dylib");
    let bundle = bundle_and_old_install(dir.path(), &c.nanosb_home);
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(std::fs::read_to_string(&lib).unwrap(), "fw-new");
    assert!(
        !bundled::prev_of(&lib).exists(),
        ".prev dropped once 0.4.0 answers"
    );
    assert_eq!(mon.state(), RuntimeState::Running);
}

#[test]
fn an_update_that_does_not_start_is_rolled_back() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(dir.path());
    let lib = c.nanosb_home.join("libs/libkrunfw.5.dylib");
    let bundle = bundle_and_old_install(dir.path(), &c.nanosb_home);
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Fail("Error: bad build"));
    assert_eq!(
        mon.check(&deps(&sp, &st, &hooks)),
        Duration::ZERO,
        "retry at once"
    );
    assert_eq!(std::fs::read_to_string(&lib).unwrap(), "fw-old");
    assert_eq!(
        hooks.notices.lock().unwrap().as_slice(),
        &["The runtime update did not start; the previous runtime was put back.".to_string()]
    );
}

#[test]
fn a_fresh_install_that_does_not_start_counts_as_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(dir.path());
    let home = c.nanosb_home.clone();
    let bundle = Bundle {
        helper: dir.path().join("bundle/nanosb-runtime"),
        sidecar_dir: dir.path().join("bundle"),
        resources: dir.path().join("res"),
    };
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Fail("Error: bad build"));
    assert_eq!(mon.check(&deps(&sp, &st, &hooks)), backoff_delay(1));
    assert!(home.join("bin/nanosb-runtime").is_file(), "installed");
    assert!(
        hooks
            .notices
            .lock()
            .unwrap()
            .iter()
            .all(|n| !n.contains("put back")),
        "nothing was put back"
    );
    assert_eq!(mon.state(), RuntimeState::Starting);
}

#[test]
fn an_update_waits_while_sandboxes_run_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.running_sandboxes = |_| 1;
    let lib = c.nanosb_home.join("libs/libkrunfw.5.dylib");
    let bundle = bundle_and_old_install(dir.path(), &c.nanosb_home);
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    mon.check(&d);
    assert_eq!(std::fs::read_to_string(&lib).unwrap(), "fw-old");
    let notices = hooks.notices.lock().unwrap().clone();
    assert_eq!(notices.len(), 1, "said once: {notices:?}");
    assert!(
        notices[0].starts_with("Runtime 0.4.0 is ready to install."),
        "{notices:?}"
    );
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
    while !(socket.exists() && pidfile.exists()) && Instant::now() < deadline {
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

#[test]
fn restart_during_a_deferred_update_installs_and_starts_from_nanosb_home() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    c.version_of = version_in_body;
    c.running_sandboxes = |_| 1;
    let home = c.nanosb_home.clone();
    let helper_body = |v: &str| format!("#!/bin/sh\nv={v}\n");
    let put = |p: &Path, body: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let bundle = Bundle {
        helper: dir.path().join("app/nanosb-runtime"),
        sidecar_dir: dir.path().join("app"),
        resources: dir.path().join("res"),
    };
    put(&bundle.helper, &helper_body("0.4.0"));
    put(
        &dir.path().join("res/libs/libkrunfw.5.dylib"),
        "fw-new-bigger",
    );
    put(&home.join("bin/nanosb-runtime"), &helper_body("0.3.1"));
    put(&home.join("libs/libkrunfw.5.dylib"), "fw-old");
    let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let sp = FakeSpawner::default();
    let st = FakeStopper {
        outside: Mutex::new(Some(old)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    mon.check(&d);
    assert_eq!(
        std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
        "fw-old",
        "deferred"
    );
    assert_eq!(sp.spawns(), 0);

    let status = mon.restart(&d).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
        "fw-new-bigger"
    );
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        &[home.join("bin/nanosb-runtime")],
        "started from NANOSB_HOME, not the app bundle"
    );
    assert_eq!(status.source, RuntimeSource::SpawnedInstalled);
    // Committed once it answered: no `.prev`, no marker.
    assert!(!bundled::prev_of(&home.join("libs/libkrunfw.5.dylib")).exists());
    assert!(!home.join(bundled::INSTALL_MARKER).exists());
}

/// The deferred-update fixture: bundle 0.4.0 in `dir/app`, 0.3.1 installed
/// in `home` with an older libkrunfw, versions read from the scripts.
fn deferred_fixture(dir: &Path, c: &mut RuntimeCfg) -> Bundle {
    use std::os::unix::fs::PermissionsExt;
    c.version_of = version_in_body;
    let home = c.nanosb_home.clone();
    let put = |p: &Path, body: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let bundle = Bundle {
        helper: dir.join("app/nanosb-runtime"),
        sidecar_dir: dir.join("app"),
        resources: dir.join("res"),
    };
    put(&bundle.helper, "#!/bin/sh\nv=0.4.0\n");
    put(&dir.join("res/libs/libkrunfw.5.dylib"), "fw-new-bigger");
    put(&home.join("bin/nanosb-runtime"), "#!/bin/sh\nv=0.3.1\n");
    put(&home.join("libs/libkrunfw.5.dylib"), "fw-old");
    bundle
}

#[test]
fn a_restart_whose_install_fails_starts_the_installed_helper() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    let bundle = deferred_fixture(dir.path(), &mut c);
    c.running_sandboxes = |_| 1;
    c.free_bytes = |_| Some(1024); // the disk is full
    let home = c.nanosb_home.clone();
    let old = FakeHelper::bind(c.helper_socket.clone(), PROTOCOL_VERSION, "0.3.1");
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let sp = FakeSpawner::default();
    sp.then(Next::Start("0.3.1"));
    let st = FakeStopper {
        outside: Mutex::new(Some(old)),
        ..FakeStopper::default()
    };
    let hooks = RecHooks::default();
    let d = deps(&sp, &st, &hooks);
    mon.check(&d); // deferred: sandboxes run
    let status = mon.restart(&d).unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
        "fw-old",
        "nothing installed"
    );
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        &[home.join("bin/nanosb-runtime")],
        "the installed helper, beside the files it matches, not the bundled one"
    );
    assert_eq!(status.source, RuntimeSource::SpawnedInstalled);
    assert_eq!(status.runtime_version, "0.3.1");
    let notices = hooks.notices.lock().unwrap().clone();
    assert!(
        notices.iter().any(|n| n
            .starts_with("Could not install the bundled runtime 0.4.0: not enough disk space")
            && n.contains("the update is pending")),
        "{notices:?}"
    );
    assert!(!home.join(bundled::INSTALL_MARKER).exists());
}

#[test]
fn a_launch_whose_install_fails_starts_the_installed_helper() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    let bundle = deferred_fixture(dir.path(), &mut c);
    c.free_bytes = |_| Some(1024);
    let home = c.nanosb_home.clone();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Start("0.3.1"));
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        &[home.join("bin/nanosb-runtime")]
    );
    assert_eq!(mon.state(), RuntimeState::Running);
    // The bundled helper is newer, but an R2 replacement would start it
    // beside the old files too: nothing is replaced.
    mon.check(&deps(&sp, &st, &hooks));
    assert_eq!(*st.calls.lock().unwrap(), 0);
    assert_eq!(sp.spawns(), 1);
}

#[test]
fn a_helper_that_dies_while_an_update_waits_restarts_from_nanosb_home() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = cfg(dir.path());
    let bundle = deferred_fixture(dir.path(), &mut c);
    c.running_sandboxes = |_| 1;
    let home = c.nanosb_home.clone();
    let mon = RuntimeMonitor::new(c).with_bundle(Some(bundle));
    let (sp, st, hooks) = (
        FakeSpawner::default(),
        FakeStopper::default(),
        RecHooks::default(),
    );
    sp.then(Next::Start("0.3.1")).then(Next::Start("0.3.1"));
    let d = deps(&sp, &st, &hooks);
    // Launch: the update waits for the sandboxes; the helper starts from
    // NANOSB_HOME, beside the files it matches.
    mon.check(&d);
    assert_eq!(
        std::fs::read_to_string(home.join("libs/libkrunfw.5.dylib")).unwrap(),
        "fw-old",
        "deferred"
    );
    // It dies; the automatic restart starts the installed one again.
    sp.kill_all();
    mon.check(&d);
    assert_eq!(
        sp.spawned.lock().unwrap().as_slice(),
        &[
            home.join("bin/nanosb-runtime"),
            home.join("bin/nanosb-runtime")
        ],
        "never the bundled helper beside the older files"
    );
    assert_eq!(mon.state(), RuntimeState::Running);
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
