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
use super::{SandboxState, SupervisorState};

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
    /// Process `pid` may be it. Never signalled.
    Unknown { pid: i32 },
}

/// The VM of the sandbox in `dir`.
pub fn vm_of(dir: &Path) -> Vm {
    let lock = dir.join(LOCK_FILE);
    if nanosb_platform::sys::is_locked(&lock) {
        let told = std::fs::read_to_string(&lock).unwrap_or_default();
        let mut words = told.split_whitespace();
        let pid = words.next().and_then(|w| w.parse().ok());
        let stamp = words.next().and_then(|w| w.parse().ok());
        return match (pid, stamp) {
            (Some(pid), Some(stamp)) => Vm::Runs { pid, stamp },
            _ => Vm::Unknown {
                pid: pid.unwrap_or(0),
            },
        };
    }
    if lock.exists() {
        return Vm::Gone;
    }
    // A runtime from before the lock: the pid its state names.
    let state = SupervisorClient::at(dir.to_path_buf()).read_state();
    match state.filter(|s| s.state.is_active()) {
        Some(s) => recorded(&s),
        None => Vm::Gone,
    }
}

/// How much earlier than its run's `started_at` a VM process may read as
/// created (clock ticks).
const MARGIN: Duration = Duration::from_secs(1);

/// The VM process an older runtime's `state` names: proven by being a VM boot
/// process created since the run began; ruled out (the pid was given to
/// another process) by being anything else.
fn recorded(state: &SupervisorState) -> Vm {
    if cfg!(windows) {
        // A job object ends the VM with its supervisor.
        return Vm::Gone;
    }
    let Some(pid) = state.pid.filter(|p| *p > 0) else {
        return Vm::Gone;
    };
    let process = match ProcessHandle::open(pid) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vm::Gone,
        Err(_) => return Vm::Unknown { pid },
    };
    let started = chrono::DateTime::parse_from_rfc3339(&state.started_at)
        .map(std::time::SystemTime::from)
        .ok();
    let (Some(started), Ok(created), Ok(stamp)) =
        (started, process.creation_time(), process.creation_stamp())
    else {
        return Vm::Unknown { pid };
    };
    if created + MARGIN < started {
        return Vm::Gone;
    }
    let command = nanosb_platform::process::list_processes()
        .ok()
        .and_then(|all| all.into_iter().find(|p| p.pid as i64 == i64::from(pid)))
        .and_then(|p| p.cmdline);
    match command {
        Some(c) if c.split_whitespace().any(|w| w == "internal-boot-vm") => Vm::Runs { pid, stamp },
        Some(_) => Vm::Gone,
        None => Vm::Unknown { pid },
    }
}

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
    let client = SupervisorClient::at(dir.to_path_buf());
    if client.is_running() {
        return Ok(Orphan::None);
    }
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let (pid, stamp) = match vm_of(dir) {
        Vm::Gone => {
            return Ok(if record_stopped(dir) {
                Orphan::Recorded
            } else {
                Orphan::None
            })
        }
        Vm::Runs { pid, stamp } => (pid, stamp),
        Vm::Unknown { pid } => {
            return Err(format!(
                "the supervisor of '{name}' ended, and process {pid} may still be its VM, so nothing was changed. End that process if it is, or restart the computer"
            ))
        }
    };
    let process = ProcessHandle::open(pid).map_err(|e| format!("the VM of '{name}': {e}"))?;
    if process.creation_stamp().ok() != Some(stamp) {
        // It ended just now.
        return end_orphan_gone(dir, &name);
    }
    let _ = process.terminate(StopKind::Force);
    if !process.wait_exit(Duration::from_secs(5)).unwrap_or(false) {
        return Err(format!(
            "the VM of '{name}' (process {pid}) could not be ended"
        ));
    }
    end_orphan_gone(dir, &name)
}

/// The rest of [`end_orphan`] once its VM process ended.
fn end_orphan_gone(dir: &Path, name: &str) -> Result<Orphan, String> {
    if vm_of(dir) != Vm::Gone {
        return Err(format!("another VM of '{name}' runs"));
    }
    record_stopped(dir);
    Ok(Orphan::Ended)
}

/// A dead supervisor's `state.json` says that the sandbox runs: it was killed.
/// `false` when it does not say so.
fn record_stopped(dir: &Path) -> bool {
    let client = SupervisorClient::at(dir.to_path_buf());
    let Some(mut state) = client.read_state().filter(|s| s.state.is_active()) else {
        return false;
    };
    let run = (state.started_at.clone(), state.supervisor_pid);
    state.state = SandboxState::Stopped;
    state.pid = None;
    state.supervisor_pid = None;
    state.boot = None;
    state.exec_ready = false;
    state.exit_code = Some(137);
    state.exited_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64);
    let tmp = dir.join("state.json.orphan.tmp");
    let written = serde_json::to_string_pretty(&state)
        .map_err(std::io::Error::other)
        .and_then(|json| std::fs::write(&tmp, json))
        .and_then(|()| nanosb_platform::sys::restrict_to_user(&tmp, false))
        .and_then(|()| {
            // A new supervisor may have written meanwhile: its state stands.
            let now = client
                .read_state()
                .map(|s| (s.started_at, s.supervisor_pid));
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
    if nanosb_platform::local::LocalStream::connect(&sock).is_err() {
        let _ = std::fs::remove_file(&sock);
    }
    true
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;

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
            let child = std::process::Command::new("sh")
                .args(["-c", "sleep 60; :"])
                .args(args)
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

    /// A pid that names another process now is no VM, and is left alone.
    #[test]
    fn a_reused_pid_is_not_touched() {
        let mut vm = FakeVm::new(false, &["something else"]);
        assert_eq!(vm_of(vm.dir.path()), Vm::Gone);
        assert_eq!(end_orphan(vm.dir.path()), Ok(Orphan::Recorded));
        assert!(vm.alive());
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
        assert_eq!(vm_of(&dir), Vm::Unknown { pid: 0 });
    }
}
