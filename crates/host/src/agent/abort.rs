//! Undo a create that failed after the supervisor was spawned: stop the
//! supervisor, wait for it to exit, then tear down the project clone, so a
//! failed create leaks neither a process nor a clone.

use std::time::{Duration, Instant};

use crate::supervisor::client::SupervisorClient;

/// Stops a spawned supervisor (a seam so the cleanup is testable).
pub(crate) trait SupervisorStopper {
    /// Stop sandbox `name`'s supervisor (`pid`) and return once it has exited.
    fn stop(&self, name: &str, pid: u32) -> anyhow::Result<()>;
}

/// The real stopper: a forced `stop` over the control socket, then waiting
/// for the process to exit, escalating to `SIGTERM` / `SIGKILL`.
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
        let requested = SupervisorClient::new(name).stop(true);
        let pid = libc::pid_t::try_from(pid)
            .map_err(|_| anyhow::anyhow!("supervisor pid {pid} is out of range"))?;
        let result = if wait_exit(pid, self.exit_grace) {
            Ok(())
        } else {
            signal(pid, libc::SIGTERM);
            if wait_exit(pid, self.term_grace) {
                Ok(())
            } else {
                signal(pid, libc::SIGKILL);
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
        result
    }
}

fn signal(pid: libc::pid_t, sig: libc::c_int) {
    // SAFETY: plain kill(2) on a pid this process spawned.
    unsafe {
        libc::kill(pid, sig);
    }
}

/// Wait until `pid` has exited. It is reaped when it is our child (the
/// supervisor is spawned by this process and never waited on otherwise).
fn wait_exit(pid: libc::pid_t, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let mut status = 0;
        // SAFETY: non-blocking waitpid on a single pid.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == pid {
            return true;
        }
        if rc < 0 {
            // ECHILD: not our child (or already reaped) — probe instead.
            // SAFETY: signal 0 only checks that the pid exists.
            let alive = unsafe { libc::kill(pid, 0) } == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            if !alive {
                return true;
            }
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
    project: Option<sandbox::ProjectMount>,
) -> String {
    match stopper.stop(name, pid) {
        Ok(()) => match project {
            None => "the supervisor was stopped".to_string(),
            Some(mut pm) => match pm.teardown() {
                Ok(()) => "the supervisor was stopped and the project clone removed".to_string(),
                Err(e) => format!(
                    "the supervisor was stopped, but the project clone teardown failed: {e}"
                ),
            },
        },
        Err(e) => {
            let kept = project
                .and_then(|pm| pm.worktree_base)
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
        let what = abort_spawned(&stopper, "sb", 42, Some(pm));
        assert_eq!(*stopper.stopped.borrow(), vec![("sb".to_string(), 42)]);
        assert!(what.contains("clone removed"), "{what}");
        assert!(!clone.exists(), "clone torn down");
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
        let what = abort_spawned(&stopper, "sb", 42, Some(pm));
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

    #[test]
    fn wait_exit_reaps_an_exited_child() {
        let child = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = libc::pid_t::try_from(child.id()).unwrap();
        drop(child);
        assert!(wait_exit(pid, Duration::from_secs(5)));
    }

    #[test]
    fn control_stopper_signals_a_supervisor_that_ignores_stop() {
        // No control socket: the stop request is a no-op, so the stopper must
        // signal the process itself.
        let child = Command::new("/bin/sh")
            .args(["-c", "sleep 30"])
            .spawn()
            .unwrap();
        let pid = child.id();
        drop(child);
        let stopper = ControlStopper {
            exit_grace: Duration::from_millis(200),
            term_grace: Duration::from_secs(5),
        };
        let started = Instant::now();
        // A never-started sandbox has no state, so `stop` returns at once and
        // the exit grace runs out before SIGTERM.
        stopper
            .stop("nanosb-abort-test-no-such-sandbox", pid)
            .unwrap();
        assert!(started.elapsed() >= stopper.exit_grace);
        let alive = unsafe { libc::kill(libc::pid_t::try_from(pid).unwrap(), 0) } == 0;
        assert!(!alive, "the supervisor was signalled and reaped");
    }
}
