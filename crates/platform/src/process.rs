//! Process control: liveness, signals, suspend/resume, stop handlers.
//!
//! The implementation is selected per OS: signals on Unix; named events,
//! `TerminateProcess` and Job Objects on Windows.

#[cfg(unix)]
pub use crate::process_unix::{
    configure_detached, contract_exit_code, detach_current_process, install_stop_handler, is_alive,
    is_suspended, own_child, resume, suspend, terminate, OwnedChildGuard,
};
#[cfg(windows)]
pub use crate::process_windows::{
    configure_detached, contract_exit_code, detach_current_process, install_stop_handler, is_alive,
    is_suspended, own_child, resume, suspend, terminate, OwnedChildGuard,
};

/// Contract exit code for a process that stopped gracefully (SIGTERM).
pub const EXIT_TERMINATED: i32 = 143;
/// Contract exit code for a process that was force-killed (SIGKILL).
pub const EXIT_KILLED: i32 = 137;

/// How [`terminate`] should stop a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKind {
    /// SIGTERM on Unix; the `Local\nanosb-stop-<pid>` event on Windows.
    Graceful,
    /// SIGKILL on Unix; `TerminateProcess(pid, 137)` on Windows.
    Force,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const ENV: &str = "NANOSB_PLATFORM_TEST_CHILD";

    /// Re-entry point: the test binary re-executes itself and runs this test
    /// in a mode selected by `ENV`. Returns immediately in a normal run.
    #[test]
    fn helper_child() {
        static STOP: AtomicBool = AtomicBool::new(false);
        let Ok(mode) = std::env::var(ENV) else {
            return;
        };
        match mode.as_str() {
            "sleep" => std::thread::sleep(Duration::from_secs(60)),
            "wait_stop" => {
                install_stop_handler(&STOP);
                println!("ready");
                let deadline = Instant::now() + Duration::from_secs(30);
                while !STOP.load(Ordering::SeqCst) {
                    if Instant::now() > deadline {
                        std::process::exit(1);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::process::exit(0);
            }
            other => panic!("unknown mode {other}"),
        }
    }

    struct Reaper(Child);
    impl Drop for Reaper {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn spawn_helper(mode: &str) -> Reaper {
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "process::tests::helper_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ENV, mode)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Reaper(child)
    }

    /// Wait until the child prints "ready" (handler installed).
    fn wait_ready(r: &mut Reaper) {
        use std::io::{BufRead, BufReader};
        let out = r.0.stdout.take().unwrap();
        for line in BufReader::new(out).lines() {
            if line.unwrap().trim().ends_with("ready") {
                return;
            }
        }
        panic!("child exited before ready");
    }

    fn wait_exit(r: &mut Reaper, secs: u64) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            if let Some(s) = r.0.try_wait().unwrap() {
                return s;
            }
            assert!(Instant::now() < deadline, "child did not exit in time");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn is_alive_true_for_running_child_false_after_exit() {
        let mut c = spawn_helper("sleep");
        let pid = c.0.id() as i32;
        assert!(is_alive(pid));
        c.0.kill().unwrap();
        c.0.wait().unwrap();
        assert!(!is_alive(pid));
    }

    #[test]
    fn is_alive_false_for_nonsense_pid() {
        assert!(!is_alive(i32::MAX - 7));
        assert!(!is_alive(0));
        assert!(!is_alive(-1));
    }

    #[test]
    fn force_terminate_yields_137() {
        let mut c = spawn_helper("sleep");
        terminate(c.0.id() as i32, StopKind::Force).unwrap();
        let st = wait_exit(&mut c, 5);
        assert_eq!(contract_exit_code(st), EXIT_KILLED);
    }

    #[cfg(unix)]
    #[test]
    fn graceful_terminate_without_handler_yields_143() {
        let mut c = spawn_helper("sleep");
        // Give the child time to start; default SIGTERM disposition kills it.
        std::thread::sleep(Duration::from_millis(300));
        terminate(c.0.id() as i32, StopKind::Graceful).unwrap();
        let st = wait_exit(&mut c, 5);
        assert_eq!(contract_exit_code(st), EXIT_TERMINATED);
    }

    #[cfg(windows)]
    #[test]
    fn graceful_terminate_without_handler_on_windows_is_not_found() {
        let c = spawn_helper("sleep");
        let pid = c.0.id() as i32;
        std::thread::sleep(Duration::from_millis(300));
        let err = terminate(pid, StopKind::Graceful).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert!(is_alive(pid));
    }

    #[cfg(windows)]
    #[test]
    fn owned_child_dies_when_guard_dropped() {
        let mut c = spawn_helper("sleep");
        let guard = own_child(&c.0).unwrap();
        assert!(is_alive(c.0.id() as i32));
        drop(guard);
        wait_exit(&mut c, 5);
    }

    #[test]
    fn graceful_terminate_sets_flag_in_cooperating_child() {
        let mut c = spawn_helper("wait_stop");
        wait_ready(&mut c);
        terminate(c.0.id() as i32, StopKind::Graceful).unwrap();
        let st = wait_exit(&mut c, 5);
        assert_eq!(st.code(), Some(0));
    }

    #[test]
    fn suspend_then_resume_keeps_child_alive() {
        let c = spawn_helper("sleep");
        let pid = c.0.id() as i32;
        suspend(pid).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(is_alive(pid));
        resume(pid).unwrap();
        assert!(is_alive(pid));
    }

    #[test]
    fn is_suspended_tracks_suspend_and_resume() {
        let c = spawn_helper("sleep");
        let pid = c.0.id() as i32;
        if cfg!(windows) {
            // Not answerable per process on Windows: a typed error.
            let e = is_suspended(pid).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
            return;
        }
        assert!(!is_suspended(pid).unwrap());
        suspend(pid).unwrap();
        // SIGSTOP delivery is asynchronous; wait until the kernel reports it.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !is_suspended(pid).unwrap() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(is_suspended(pid).unwrap());
        resume(pid).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while is_suspended(pid).unwrap() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!is_suspended(pid).unwrap());
    }

    #[test]
    fn own_child_and_configure_detached_are_usable() {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "process::tests::helper_child"])
            .env(ENV, "sleep")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_detached(&mut cmd);
        let r = Reaper(cmd.spawn().unwrap());
        let _guard = own_child(&r.0).unwrap();
        assert!(is_alive(r.0.id() as i32));
    }
}
