//! A sandbox's VM process whose supervisor died.
//!
//! A supervisor ends its VM. One that is killed can't: a VM ends itself once
//! its supervisor is gone (the runtime's boot process watches for that; on
//! Windows a job object does it), but one an earlier runtime started, or one
//! that is suspended, may still be there, writing to the sandbox's disk and
//! its shared folders. So "the supervisor is gone" is never enough to save a
//! clone, delete a folder or start the sandbox again.
//!
//! The VM process holds an exclusive lock on `<sandbox>/vm.lock` for its
//! whole life and writes its pid and creation stamp in it: while the lock is
//! held, that is this sandbox's VM and no other process.

use std::path::Path;
use std::time::Duration;

use nanosb_platform::process::{ProcessHandle, StopKind};

use super::client::SupervisorClient;
use super::SupervisorState;

/// The lock file in the sandbox's folder. Its path reaches the VM process as
/// [`LOCK_ENV`].
pub const LOCK_FILE: &str = "vm.lock";

/// The environment variable that tells the VM process its lock file.
pub const LOCK_ENV: &str = "NANOSB_VM_LOCK";

/// What there is of a sandbox's VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vm {
    /// No process of it runs.
    Gone,
    /// Process `pid`, proven to be it: it has the creation stamp.
    Runs { pid: i32, stamp: u64 },
    /// Something may still run: process `pid`, where that is known. Never
    /// signalled.
    Unknown { pid: Option<i32> },
}

/// The VM of the sandbox in `dir`.
pub fn vm_of(dir: &Path) -> Vm {
    let lock = dir.join(LOCK_FILE);
    let state = || SupervisorClient::at(dir.to_path_buf()).read_state();
    let Ok(locked) = nanosb_platform::sys::is_locked(&lock) else {
        // Where files can't be locked no VM starts; one that had is over once
        // its supervisor says so.
        return match state() {
            Some(s) if !s.state.is_active() => Vm::Gone,
            // No state and nothing that answers: no supervisor, so no VM.
            None if !SupervisorClient::at(dir.to_path_buf()).is_running() => Vm::Gone,
            _ => Vm::Unknown { pid: None },
        };
    };
    if locked {
        let told = std::fs::read_to_string(&lock).unwrap_or_default();
        let mut words = told.split_whitespace();
        let pid = words.next().and_then(|w| w.parse().ok());
        let stamp = words.next().and_then(|w| w.parse().ok());
        return match (pid, stamp) {
            (Some(pid), Some(stamp)) => Vm::Runs { pid, stamp },
            _ => Vm::Unknown { pid },
        };
    }
    // Free, but an older runtime, which takes no lock, may have started it
    // last: the pid its state names.
    match state().filter(|s| s.state.is_active()) {
        Some(s) => recorded(&s),
        None => Vm::Gone,
    }
}

/// How much earlier than its run's `started_at` a VM process may read as
/// created (clock ticks).
const MARGIN: Duration = Duration::from_secs(1);

/// The VM process that `state` names by its pid alone: proven by being a VM
/// boot process created since the run began, and no other live supervisor's;
/// ruled out (the pid was given to another process) by being anything else.
/// On Windows, where a job object ends the VM with its supervisor and no
/// command line can be read, it is never proven: a runtime process may be it,
/// and is waited for.
fn recorded(state: &SupervisorState) -> Vm {
    let Some(pid) = state.pid.filter(|p| *p > 0) else {
        return Vm::Gone;
    };
    let process = match ProcessHandle::open(pid) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vm::Gone,
        Err(_) => return Vm::Unknown { pid: Some(pid) },
    };
    let started = chrono::DateTime::parse_from_rfc3339(&state.started_at)
        .map(std::time::SystemTime::from)
        .ok();
    let (Some(started), Ok(created), Ok(stamp)) =
        (started, process.creation_time(), process.creation_stamp())
    else {
        return Vm::Unknown { pid: Some(pid) };
    };
    if created + MARGIN < started {
        return Vm::Gone;
    }
    let Ok(all) = nanosb_platform::process::list_processes() else {
        return Vm::Unknown { pid: Some(pid) };
    };
    let find = |pid: i64| all.iter().find(|p| i64::from(p.pid) == pid);
    let Some(it) = find(i64::from(pid)) else {
        return Vm::Gone;
    };
    // Another sandbox's VM that was given the pid.
    if find(i64::from(it.ppid)).is_some_and(|parent| {
        is_runtime(parent) && state.supervisor_pid.map(i64::from) != Some(i64::from(parent.pid))
    }) {
        return Vm::Gone;
    }
    match &it.cmdline {
        Some(c) if c.split_whitespace().any(|w| w == "internal-boot-vm") => Vm::Runs { pid, stamp },
        // It may be the VM on its way out: until it is gone its files are open.
        Some(c) if on_its_way_out(c) => Vm::Unknown { pid: Some(pid) },
        Some(_) => Vm::Gone,
        None if is_runtime(it) => Vm::Unknown { pid: Some(pid) },
        None => Vm::Gone,
    }
}

/// Whether `ps` shows no arguments of a program of ours as it is exiting: it has given
/// its memory back and is not a zombie yet. Then its command is `(nanosb)` on macOS and
/// `[nanosb]` on Linux. (Other processes can have a name like that all the time.)
fn on_its_way_out(command: &str) -> bool {
    let within = |open: char, close: char| command.strip_prefix(open)?.strip_suffix(close);
    let name = within('(', ')').or_else(|| within('[', ']'));
    name.is_some_and(|name| name.starts_with("nanosb"))
}

/// Whether process `pid` may run any program of ours (also a test of ours);
/// `true` when that can't be told.
pub(super) fn may_be_ours(pid: i32) -> bool {
    let Ok(all) = nanosb_platform::process::list_processes() else {
        return true;
    };
    let ours = |p: &nanosb_platform::process::ProcInfo| {
        let shown = p.exe.file_name().unwrap_or_default().to_string_lossy();
        shown.is_empty() || shown.starts_with("nanosb")
    };
    all.iter()
        .find(|p| i64::from(p.pid) == i64::from(pid))
        .is_some_and(ours)
}

/// Whether `p` runs one of our programs (`nanosb`, `nanosb-runtime`), as a
/// supervisor does.
fn is_runtime(p: &nanosb_platform::process::ProcInfo) -> bool {
    let file = |path: &Path| {
        path.file_stem()
            .is_some_and(|n| n == "nanosb" || n == "nanosb-runtime")
    };
    file(&p.exe)
        || p.cmdline
            .as_deref()
            .and_then(|c| c.split_whitespace().next())
            .is_some_and(|program| file(Path::new(program)))
}

/// How an `Err` of [`end_orphan`] / [`end_vm`] ends when another run is there by
/// now, which was left alone.
pub const STARTED_AGAIN: &str = "was started again meanwhile";

/// What [`end_orphan`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orphan {
    /// Nothing to do: the supervisor lives and answers for its VM, or the
    /// sandbox had ended.
    None,
    /// Supervisor and VM were gone; the sandbox is recorded as stopped now.
    Recorded,
    /// Its VM still ran and was ended; recorded as stopped.
    Ended,
}

/// End the VM of the sandbox in `dir` if its supervisor is gone, and record
/// the sandbox as stopped. `Err`: something may still run, so nothing of the
/// sandbox may be saved, deleted or started.
pub fn end_orphan(dir: &Path) -> Result<Orphan, String> {
    // The run is noted first: one that is started after the look below is not it.
    let first = run_at(dir);
    if SupervisorClient::at(dir.to_path_buf()).is_running() {
        return Ok(Orphan::None);
    }
    end_vm_of(dir, first)
}

/// How long [`end_vm`] waits for the VM to be gone.
const END_WAIT: Duration = Duration::from_secs(5);

/// [`end_orphan`] for a caller that knows that the supervisor is gone,
/// whatever `state.json` says. The VM ends itself then, so what is found may
/// be gone a moment later: it is looked at again until [`END_WAIT`] is over.
pub fn end_vm(dir: &Path) -> Result<Orphan, String> {
    end_vm_of(dir, run_at(dir))
}

/// [`end_vm`] for the run `first`, which was there when the look began.
fn end_vm_of(dir: &Path, first: Option<Run>) -> Result<Orphan, String> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let deadline = std::time::Instant::now() + END_WAIT;
    let mut ended = false;
    let mut signalled = None;
    loop {
        let found = vm_of(dir);
        // A new supervisor's VM is not ours to end. (Read after the VM was
        // found: one of a later run has a later state.)
        if found != Vm::Gone && another_run(dir, first.as_ref()) {
            return Err(format!("'{name}' {STARTED_AGAIN}"));
        }
        match found {
            Vm::Gone => {
                let recorded = record_stopped(dir, first.as_ref())
                    .ok_or_else(|| format!("'{name}' {STARTED_AGAIN}"))?;
                return Ok(match (recorded, ended) {
                    (_, true) => Orphan::Ended,
                    (true, false) => Orphan::Recorded,
                    (false, false) => Orphan::None,
                });
            }
            Vm::Runs { pid, stamp } if signalled != Some((pid, stamp)) => {
                match ProcessHandle::open(pid) {
                    Ok(process) if process.creation_stamp().ok() == Some(stamp) => {
                        let _ = process.terminate(StopKind::Force);
                        (ended, signalled) = (true, Some((pid, stamp)));
                    }
                    // It ended just now: the next look says so.
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(format!("the VM of '{name}' (process {pid}): {e}")),
                }
            }
            _ => {}
        }
        if std::time::Instant::now() >= deadline {
            return Err(still_there(dir, &name, found));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Why [`end_vm`] gave up on `found`.
fn still_there(dir: &Path, name: &str, found: Vm) -> String {
    let lock = dir.join(LOCK_FILE);
    match found {
        Vm::Unknown { pid: Some(pid) } => format!(
            "the supervisor of '{name}' ended, and process {pid} may still be its VM, so nothing was changed. End that process if it is, or restart the computer"
        ),
        Vm::Unknown { pid: None } => match nanosb_platform::sys::is_locked(&lock) {
            Err(e) => format!(
                "the supervisor of '{name}' ended, and it can't be told whether its VM still runs, so nothing was changed: {}",
                nanosb_platform::sys::no_lock(&lock, &e)
            ),
            Ok(_) => format!(
                "the supervisor of '{name}' ended, but its VM still runs and did not say which process it is, so nothing was changed. Try again in a moment, or restart the computer"
            ),
        },
        Vm::Runs { pid, .. } => format!("the VM of '{name}' (process {pid}) could not be ended"),
        Vm::Gone => format!("the VM of '{name}' could not be ended"),
    }
}

/// What tells one run's `state.json` from another's.
type Run = (String, Option<i32>, Option<u64>);

fn run_of(state: SupervisorState) -> Run {
    (
        state.started_at,
        state.supervisor_pid,
        state.supervisor_created,
    )
}

fn run_at(dir: &Path) -> Option<Run> {
    let state = SupervisorClient::at(dir.to_path_buf()).read_state();
    state.map(run_of)
}

/// Whether the state in `dir` is another run's than `first`. The last word of
/// `first` itself, which drops the supervisor's pid, is not.
fn another_run(dir: &Path, first: Option<&Run>) -> bool {
    let Some(now) = SupervisorClient::at(dir.to_path_buf()).read_state() else {
        return first.is_some();
    };
    first.is_none_or(|first| {
        first.0 != now.started_at || (now.state.is_active() && *first != run_of(now))
    })
}

/// The `state.json` of the dead supervisor's run `first` says that the sandbox runs:
/// write down that it is over, and that nobody saw how, as every look at it says.
/// `Some(false)` when it does not say so. `None`, and nothing is written, when
/// another supervisor's run is there by now.
fn record_stopped(dir: &Path, first: Option<&Run>) -> Option<bool> {
    let client = SupervisorClient::at(dir.to_path_buf());
    let Some(state) = client.read_state().filter(|s| s.state.is_active()) else {
        return Some(false);
    };
    let run = run_of(state.clone());
    if first != Some(&run) {
        return None;
    }
    let state = super::client::ended_unseen(dir, state);
    let tmp = dir.join("state.json.orphan.tmp");
    let written = serde_json::to_string_pretty(&state)
        .map_err(std::io::Error::other)
        .and_then(|json| std::fs::write(&tmp, json))
        .and_then(|()| nanosb_platform::sys::restrict_to_user(&tmp, false))
        .and_then(|()| {
            // A new supervisor may have written meanwhile: its state stands.
            let now = client.read_state().map(run_of);
            if now.as_ref() != Some(&run) {
                return std::fs::remove_file(&tmp);
            }
            std::fs::rename(&tmp, dir.join("state.json"))
        });
    if let Err(e) = written {
        eprintln!("nanosb: could not record that a sandbox stopped: {e}");
    }
    // The endpoint the dead supervisor left; one that answers is not its.
    let sock = dir.join("control.sock");
    if !super::client::is_served(&sock) {
        let _ = std::fs::remove_file(&sock);
    }
    Some(true)
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use crate::supervisor::SandboxState;

    const FAKE_VM: &str = "NANOSB_TEST_FAKE_VM";

    /// What [`FakeVm`] runs. Nothing in a run of the tests.
    #[test]
    fn a_fake_vm_stands() {
        if std::env::var_os(FAKE_VM).is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    /// A process standing in for a VM: it holds `vm.lock` as the runtime's
    /// boot process does when `lock`.
    pub(crate) struct FakeVm {
        pub dir: tempfile::TempDir,
        child: std::process::Child,
        _lock: Option<std::fs::File>,
    }

    impl FakeVm {
        pub(crate) fn new(lock: bool, args: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            // This test program again, as its name begins like those of ours: what is
            // seen of it while it exits is what is seen of a VM.
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "supervisor::vm::tests::a_fake_vm_stands"])
                .args(args)
                .env(FAKE_VM, "1")
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id() as i32;
            let held = lock.then(|| {
                let path = dir.path().join(LOCK_FILE);
                let held = nanosb_platform::sys::lock_exclusive(&path).unwrap();
                let stamp = ProcessHandle::open(pid).unwrap().creation_stamp().unwrap();
                std::fs::write(&path, format!("{pid} {stamp}")).unwrap();
                held
            });
            let started = chrono::Utc::now().to_rfc3339();
            let state = format!(
                r#"{{"sandbox_name":"s","state":"running","pid":{pid},"exit_code":null,"started_at":"{started}","config_hash":"","supervisor_pid":null}}"#
            );
            std::fs::write(dir.path().join("state.json"), state).unwrap();
            Self {
                dir,
                child,
                _lock: held,
            }
        }
        pub(crate) fn alive(&mut self) -> bool {
            self.child.try_wait().unwrap().is_none()
        }
    }

    impl Drop for FakeVm {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn state(dir: &Path) -> SandboxState {
        SupervisorClient::at(dir.to_path_buf())
            .read_state()
            .unwrap()
            .state
    }

    /// The supervisor is dead, its VM is not: the sandbox is not down until
    /// that VM is ended. An older runtime's VM is known by its command.
    #[test]
    fn an_orphan_vm_is_ended_and_recorded() {
        let mut vm = FakeVm::new(false, &["internal-boot-vm"]);
        let dir = vm.dir.path().to_path_buf();
        let client = SupervisorClient::at(dir.clone());
        assert!(!client.is_running() && !client.wait_down(Duration::ZERO));
        assert_eq!(end_orphan(&dir), Ok(Orphan::Ended));
        assert!(!vm.alive() && client.wait_down(Duration::ZERO));
        assert_eq!(state(&dir), SandboxState::Stopped);
        assert_eq!(end_orphan(&dir), Ok(Orphan::None));
    }

    /// `gc` keeps a sandbox whose VM still runs, however old it is.
    #[test]
    fn gc_keeps_a_sandbox_whose_vm_runs() {
        let vm = FakeVm::new(false, &["internal-boot-vm"]);
        let much_later = std::time::SystemTime::now() + Duration::from_secs(86_400);
        assert!(crate::disk::gc_may_be_live(vm.dir.path(), much_later));
        end_orphan(vm.dir.path()).unwrap();
        assert!(!crate::disk::gc_may_be_live(vm.dir.path(), much_later));
    }

    /// One that died while starting is `error`, as every look at it says; and the
    /// state of a supervisor that was started meanwhile stands.
    #[test]
    fn a_dead_start_is_recorded_and_a_new_run_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state.json");
        let write = |started: &str| {
            let state = serde_json::json!({
                "sandbox_name": "sb", "state": "starting", "pid": null, "exit_code": null,
                "started_at": started, "config_hash": "h", "supervisor_pid": 999_999_999,
            });
            std::fs::write(&file, state.to_string()).unwrap();
        };
        let client = SupervisorClient::at(dir.path().to_path_buf());
        write("first");
        let first = client.read_state().map(run_of);
        write("second");
        let kept = std::fs::read(&file).unwrap();
        assert_eq!(record_stopped(dir.path(), first.as_ref()), None);
        assert_eq!(record_stopped(dir.path(), None), None);
        assert_eq!(std::fs::read(&file).unwrap(), kept);

        write("first");
        assert_eq!(record_stopped(dir.path(), first.as_ref()), Some(true));
        let end = client.read_state().unwrap();
        assert!(end.ended_unseen, "{end:?}");
        assert_eq!((end.state, end.exit_code), (SandboxState::Error, Some(255)));
        assert_eq!(record_stopped(dir.path(), first.as_ref()), Some(false));
    }

    /// What was noted before the look is compared with: a later run is another one,
    /// the last word of the same one is not.
    #[test]
    fn the_last_word_of_a_run_is_not_another_run() {
        let dir = tempfile::tempdir().unwrap();
        let write = |started: &str, state: &str, pid: Option<i32>| {
            let state = serde_json::json!({
                "sandbox_name": "sb", "state": state, "pid": null, "exit_code": null,
                "started_at": started, "config_hash": "h", "supervisor_pid": pid,
            });
            std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        };
        assert!(!another_run(dir.path(), None));
        write("first", "running", Some(1));
        let first = run_at(dir.path());
        assert!(another_run(dir.path(), None));
        assert!(!another_run(dir.path(), first.as_ref()));
        write("first", "stopped", None);
        assert!(!another_run(dir.path(), first.as_ref()));
        write("first", "running", Some(2));
        assert!(another_run(dir.path(), first.as_ref()));
        write("second", "stopped", None);
        assert!(another_run(dir.path(), first.as_ref()));
    }

    /// A pid that names another process now is no VM, and is left alone.
    #[test]
    fn a_reused_pid_is_not_touched() {
        let mut vm = FakeVm::new(false, &["something else"]);
        assert_eq!(vm_of(vm.dir.path()), Vm::Gone);
        assert_eq!(end_orphan(vm.dir.path()), Ok(Orphan::Recorded));
        // Nobody saw how it ended: not a kill (137) of its program.
        let end = SupervisorClient::at(vm.dir.path().to_path_buf());
        let end = end.read_state().unwrap();
        assert!(end.ended_unseen, "{end:?}");
        assert_eq!(
            (end.state, end.exit_code),
            (SandboxState::Stopped, Some(255))
        );
        assert!(vm.alive());
    }

    /// An older runtime started the sandbox last: the lock file an earlier run
    /// left says nothing about its VM.
    #[test]
    fn a_free_lock_file_does_not_hide_an_older_runtimes_vm() {
        let mut vm = FakeVm::new(false, &["internal-boot-vm"]);
        std::fs::write(vm.dir.path().join(LOCK_FILE), "1 1").unwrap();
        assert!(matches!(vm_of(vm.dir.path()), Vm::Runs { .. }));
        assert_eq!(end_orphan(vm.dir.path()), Ok(Orphan::Ended));
        assert!(!vm.alive());
    }

    /// Nothing tells any more that it is a VM, and it is not over yet.
    #[test]
    fn a_process_that_is_exiting_is_not_gone_yet() {
        for (command, exiting) in [
            ("(nanosb-runtime)", true),
            ("[nanosb]", true),
            ("(sd-pam)", false),
            ("[kworker/0:1]", false),
            ("", false),
            ("/bin/sh (nanosb)", false),
        ] {
            assert_eq!(on_its_way_out(command), exiting, "{command}");
        }
    }

    /// A new supervisor starts it while its old VM is being ended: the new one
    /// is left alone.
    #[test]
    fn a_new_run_is_left_alone() {
        let mut vm = FakeVm::new(false, &["internal-boot-vm"]);
        let dir = vm.dir.path().to_path_buf();
        // Held by nobody known, so it is waited for.
        let lock = nanosb_platform::sys::lock_exclusive(&dir.join(LOCK_FILE)).unwrap();
        let state = dir.join("state.json");
        let (pid, new) = (vm.child.id(), state.clone());
        let started = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let text = std::fs::read_to_string(&new).unwrap();
            let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
            json["supervisor_pid"] = std::process::id().into();
            json["started_at"] = chrono::Utc::now().to_rfc3339().into();
            std::fs::write(&new, json.to_string()).unwrap();
            let stamp = ProcessHandle::open(pid as i32).unwrap().creation_stamp();
            let told = format!("{pid} {}", stamp.unwrap());
            std::fs::write(new.with_file_name(LOCK_FILE), told).unwrap();
        });
        let why = end_vm(&dir).unwrap_err();
        assert!(why.contains("started again meanwhile"), "{why}");
        started.join().unwrap();
        drop(lock);
        assert!(vm.alive());
    }

    /// A VM that ends by itself while it is being looked at is no failure.
    #[test]
    fn a_vm_that_ends_meanwhile_is_waited_for() {
        let vm = FakeVm::new(false, &["internal-boot-vm"]);
        let dir = vm.dir.path().to_path_buf();
        // Its lock names a process that is gone already, and is freed later.
        let lock = nanosb_platform::sys::lock_exclusive(&dir.join(LOCK_FILE)).unwrap();
        std::fs::write(dir.join(LOCK_FILE), format!("{} 1", i32::MAX)).unwrap();
        let state = dir.join("state.json");
        let text = std::fs::read_to_string(&state).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
        json["pid"] = serde_json::Value::Null;
        std::fs::write(&state, json.to_string()).unwrap();
        let free = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(lock);
        });
        assert_eq!(end_orphan(&dir), Ok(Orphan::Recorded));
        free.join().unwrap();
    }

    /// The recorded pid was given to another sandbox's VM: its parent is a
    /// live supervisor, not the one of this state.
    #[test]
    fn another_sandboxes_vm_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let told = dir.path().join("pid");
        let boot = "sh -c 'sleep 60; :' internal-boot-vm & echo $! > \"$0\"; wait";
        let mut other = std::process::Command::new("sh");
        std::os::unix::process::CommandExt::arg0(&mut other, "nanosb-runtime");
        let mut other = other.args(["-c", boot]).arg(&told).spawn().unwrap();
        let started = |supervisor: Option<u32>| {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            let pid: i32 = loop {
                let text = std::fs::read_to_string(&told).unwrap_or_default();
                match text.trim().parse() {
                    Ok(pid) => break pid,
                    Err(_) if std::time::Instant::now() < until => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    Err(e) => panic!("{e}"),
                }
            };
            let state = serde_json::json!({
                "sandbox_name": "s", "state": "running", "pid": pid, "exit_code": null,
                "started_at": "2020-01-01T00:00:00Z", "config_hash": "",
                "supervisor_pid": supervisor,
            });
            (
                pid,
                serde_json::from_value::<SupervisorState>(state).unwrap(),
            )
        };
        let (_, theirs) = started(None);
        let (pid, own) = started(Some(other.id()));
        let (as_other, as_own) = (recorded(&theirs), recorded(&own));
        let _ = ProcessHandle::open(pid).map(|p| p.terminate(StopKind::Force));
        let _ = other.kill();
        let _ = other.wait();
        assert_eq!(as_other, Vm::Gone);
        assert!(matches!(as_own, Vm::Runs { .. }), "{as_own:?}");
    }

    /// The lock names the VM, also while the state names none (it was still
    /// starting). One that does not go away keeps the sandbox as it is.
    #[test]
    fn the_lock_names_the_vm() {
        let mut vm = FakeVm::new(true, &[]);
        let dir = vm.dir.path().to_path_buf();
        assert!(matches!(vm_of(&dir), Vm::Runs { .. }));
        // The stand-in's lock is held by this test, so it outlives the process.
        assert!(end_orphan(&dir).is_err());
        assert!(!vm.alive());
        assert_eq!(state(&dir), SandboxState::Running);
        std::fs::write(dir.join(LOCK_FILE), "").unwrap();
        assert_eq!(vm_of(&dir), Vm::Unknown { pid: None });
        let why = end_orphan(&dir).unwrap_err();
        assert!(
            !why.contains("process 0") && why.contains("still runs"),
            "{why}"
        );
    }
}
