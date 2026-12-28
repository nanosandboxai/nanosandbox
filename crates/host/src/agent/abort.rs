//! Undo a create that failed after the supervisor was spawned: stop the
//! supervisor, wait for it to exit, then tear down the project clone, so a
//! failed create leaks neither a process nor a clone.

use std::time::{Duration, Instant};

use nanosb_platform::process::StopKind;

use crate::starting::StartClaim;
use crate::supervisor::client::SupervisorClient;

/// Stops a spawned supervisor (a seam so the cleanup is testable).
pub(crate) trait SupervisorStopper {
    /// Stop sandbox `name`'s supervisor (`pid`) and return once it has exited.
    fn stop(&self, name: &str, pid: u32) -> anyhow::Result<()>;
}

/// The real stopper: a forced `stop` over the control socket, then waiting
/// for the process to exit, escalating to a graceful and then a forced
/// stop (`SIGTERM` / `SIGKILL` on Unix).
pub(crate) struct ControlStopper {
    /// How long a stopped supervisor gets to exit before it is signalled.
    pub exit_grace: Duration,
    /// How long it gets after `SIGTERM` (and again after `SIGKILL`).
    pub term_grace: Duration,
}

impl Default for ControlStopper {
    fn default() -> Self {
        Self {
            exit_grace: Duration::from_secs(10),
            term_grace: Duration::from_secs(5),
        }
    }
}

impl SupervisorStopper for ControlStopper {
    fn stop(&self, name: &str, pid: u32) -> anyhow::Result<()> {
        let client = SupervisorClient::new(name);
        let pid = i32::try_from(pid)
            .map_err(|_| anyhow::anyhow!("supervisor pid {pid} is out of range"))?;
        // It was refused because another one runs the sandbox: that one is not
        // ours to stop.
        if wait_exit(pid, Duration::ZERO) && client.is_running() {
            anyhow::bail!("another supervisor runs the sandbox");
        }
        let requested = client.stop(true);
        let result = if wait_exit(pid, self.exit_grace) {
            Ok(())
        } else {
            signal(pid, StopKind::Graceful);
            if wait_exit(pid, self.term_grace) {
                Ok(())
            } else {
                signal(pid, StopKind::Force);
                if wait_exit(pid, self.term_grace) {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("supervisor (pid {pid}) did not exit"))
                }
            }
        };
        if let Err(e) = requested {
            // The process is gone either way; the stop request's failure only
            // explains why signals were needed.
            eprintln!("nanosb-host: stop request for '{name}' failed: {e}");
        }
        crate::capacity::release_reservation(name);
        result?;
        // The supervisor's exit is not its VM's: that one may still write to
        // the clone.
        vm_gone(&client, self.exit_grace)
    }
}

/// Once the supervisor exited: its VM too, ended here if it was left. `Err`
/// while it may still run.
fn vm_gone(client: &SupervisorClient, within: Duration) -> anyhow::Result<()> {
    crate::supervisor::vm::end_orphan(client.sandbox_dir()).map_err(anyhow::Error::msg)?;
    if !client.wait_down(within) {
        anyhow::bail!("its VM did not exit");
    }
    Ok(())
}

/// Whether supervisor `pid` has ended (by itself, before anybody asked it to).
pub(crate) fn has_ended(pid: u32) -> bool {
    i32::try_from(pid).is_ok_and(|pid| wait_exit(pid, Duration::ZERO))
}

/// `SIGTERM` / `SIGKILL` on Unix; the stop event / `TerminateProcess` on
/// Windows. A failure (the process is already gone, or has no stop handler)
/// is ignored: [`wait_exit`] decides whether the process is gone.
fn signal(pid: i32, kind: StopKind) {
    let _ = nanosb_platform::process::terminate(pid, kind);
}

/// Wait until `pid` has exited. It is reaped when it is our child (the
/// supervisor is spawned by this process and never waited on otherwise).
#[cfg(unix)]
fn wait_exit(pid: i32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let mut status = 0;
        // SAFETY: non-blocking waitpid on a single pid.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid {
            return true;
        }
        if rc < 0 && !nanosb_platform::process::is_alive(pid) {
            // ECHILD: not our child (or already reaped), and gone.
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Wait until `pid` has exited. Windows has no zombies to reap: a process
/// that exited is no longer alive.
#[cfg(windows)]
fn wait_exit(pid: i32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !nanosb_platform::process::is_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Clean up after a create that failed once `pid` was spawned: stop the
/// supervisor, then tear down the clone. The clone is kept when the
/// supervisor could not be stopped (it may still be using it). Returns what
/// was done, for the error message.
pub(crate) fn abort_spawned(
    stopper: &dyn SupervisorStopper,
    name: &str,
    pid: u32,
    project: Option<(sandbox::ProjectMount, &StartClaim)>,
) -> String {
    match stopper.stop(name, pid) {
        Ok(()) => match project {
            None => "the supervisor was stopped".to_string(),
            Some((mut pm, starting)) => match super::undo_clone(starting, &mut pm) {
                Ok(()) => "the supervisor was stopped and the project clone removed".to_string(),
                Err(e) => format!(
                    "the supervisor was stopped, but the project clone teardown failed: {e}"
                ),
            },
        },
        Err(e) => {
            let kept = project
                .and_then(|(pm, _)| pm.worktree_base)
                .map(|p| format!("; the project clone {} was kept", p.display()))
                .unwrap_or_default();
            format!("the supervisor could not be stopped: {e}{kept}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::Path;
    use std::process::Command;

    struct FakeStopper {
        stopped: RefCell<Vec<(String, u32)>>,
        ok: bool,
    }

    impl SupervisorStopper for FakeStopper {
        fn stop(&self, name: &str, pid: u32) -> anyhow::Result<()> {
            self.stopped.borrow_mut().push((name.to_string(), pid));
            if self.ok {
                Ok(())
            } else {
                Err(anyhow::anyhow!("control socket gone"))
            }
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// A git repo plus a clone of it under `ProjectMount::setup_in`, with the
    /// clones root in a temp dir (never the real `~/.nanosandbox/clones`).
    fn clone_of_repo(
        id: &str,
    ) -> (
        (tempfile::TempDir, tempfile::TempDir),
        sandbox::ProjectMount,
        std::path::PathBuf,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join("README"), "hi").unwrap();
        git(tmp.path(), &["add", "README"]);
        git(tmp.path(), &["commit", "-q", "-m", "init"]);
        let mut pm = sandbox::ProjectMount::detect(tmp.path()).unwrap();
        let clones = tempfile::tempdir().unwrap();
        let clone = pm
            .setup_in(clones.path(), id, &sandbox::BranchStrategy::Auto)
            .unwrap();
        ((tmp, clones), pm, clone)
    }

    #[test]
    fn a_stopped_supervisor_gets_its_clone_torn_down() {
        let (_src, pm, clone) = clone_of_repo("abrt0001");
        let stopper = FakeStopper {
            stopped: RefCell::new(Vec::new()),
            ok: true,
        };
        let sandboxes = tempfile::tempdir().unwrap();
        let claim = crate::starting::claim(&sandboxes.path().join("sb")).unwrap();
        let what = abort_spawned(&stopper, "sb", 42, Some((pm, &claim)));
        assert_eq!(*stopper.stopped.borrow(), vec![("sb".to_string(), 42)]);
        assert!(what.contains("clone removed"), "{what}");
        assert!(!clone.exists(), "clone torn down");
    }

    /// The supervisor exited and its VM did not: it is ended before anything
    /// is torn down; one that stays means that the clone does too.
    #[cfg(unix)]
    #[test]
    fn a_failed_create_waits_for_the_vm() {
        use crate::supervisor::vm::tests::FakeVm;
        let mut vm = FakeVm::new(false, &["internal-boot-vm"]);
        let client = SupervisorClient::at(vm.dir.path().to_path_buf());
        vm_gone(&client, Duration::ZERO).unwrap();
        assert!(!vm.alive());
        // Its lock stays held here, as by a VM that does not go away.
        let vm = FakeVm::new(true, &[]);
        let client = SupervisorClient::at(vm.dir.path().to_path_buf());
        assert!(vm_gone(&client, Duration::ZERO).is_err());
    }

    #[test]
    fn a_supervisor_that_will_not_stop_keeps_the_clone() {
        let (_src, pm, clone) = clone_of_repo("abrt0002");
        let stopper = FakeStopper {
            stopped: RefCell::new(Vec::new()),
            ok: false,
        };
        // Torn down by hand afterwards (abort_spawned consumes the mount).
        let mut kept = sandbox::ProjectMount::detect(&pm.source_path).unwrap();
        kept.worktree_base = pm.worktree_base.clone();
        kept.created_branches = pm.created_branches.clone();
        let sandboxes = tempfile::tempdir().unwrap();
        let claim = crate::starting::claim(&sandboxes.path().join("sb")).unwrap();
        let what = abort_spawned(&stopper, "sb", 42, Some((pm, &claim)));
        assert!(what.contains("could not be stopped"), "{what}");
        assert!(what.contains("was kept"), "{what}");
        assert!(clone.exists(), "the supervisor may still use the clone");
        kept.teardown().unwrap();
    }

    #[test]
    fn without_a_project_only_the_supervisor_is_stopped() {
        let stopper = FakeStopper {
            stopped: RefCell::new(Vec::new()),
            ok: true,
        };
        assert_eq!(
            abort_spawned(&stopper, "sb", 7, None),
            "the supervisor was stopped"
        );
    }

    /// A child that exits at once (`exit 0`) or keeps running (`sleep 30`),
    /// ignoring any graceful stop on Windows (no stop handler).
    fn spawn_child(long: bool) -> std::process::Child {
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", if long { "sleep 30" } else { "exit 0" }]);
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                if long {
                    "ping -n 30 127.0.0.1 >NUL"
                } else {
                    "exit 0"
                },
            ]);
            c
        };
        cmd.spawn().unwrap()
    }

    #[test]
    fn wait_exit_reaps_an_exited_child() {
        let child = spawn_child(false);
        let pid = i32::try_from(child.id()).unwrap();
        drop(child);
        assert!(wait_exit(pid, Duration::from_secs(5)));
    }

    /// Our supervisor was refused, as the sandbox already runs: undoing the
    /// start does not stop the one that runs it.
    #[test]
    fn another_supervisor_of_the_sandbox_is_not_stopped() {
        let _guard = crate::GUEST_BIN_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("NANOSB_HOME");
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("NANOSB_HOME", home.path());
        let dir = home.path().join("sandboxes").join("sb");
        std::fs::create_dir_all(&dir).unwrap();
        // It runs: this process stands for its supervisor.
        let state = serde_json::json!({
            "sandbox_name": "sb", "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let mut child = spawn_child(false);
        child.wait().unwrap();
        let stopped = ControlStopper::default().stop("sb", child.id());
        match saved {
            Some(v) => std::env::set_var("NANOSB_HOME", v),
            None => std::env::remove_var("NANOSB_HOME"),
        }
        let why = stopped.unwrap_err().to_string();
        assert!(why.contains("another supervisor"), "{why}");
    }

    #[test]
    fn control_stopper_signals_a_supervisor_that_ignores_stop() {
        // No control socket: the stop request is a no-op, so the stopper must
        // signal the process itself.
        let child = spawn_child(true);
        let pid = child.id();
        drop(child);
        let stopper = ControlStopper {
            exit_grace: Duration::from_millis(200),
            term_grace: Duration::from_secs(5),
        };
        let started = Instant::now();
        // A never-started sandbox has no state, so `stop` returns at once and
        // the exit grace runs out before the process is signalled.
        stopper
            .stop("nanosb-abort-test-no-such-sandbox", pid)
            .unwrap();
        assert!(started.elapsed() >= stopper.exit_grace);
        let alive = nanosb_platform::process::is_alive(i32::try_from(pid).unwrap());
        assert!(!alive, "the supervisor was signalled and reaped");
    }
}
