//! Process control: liveness, signals, suspend/resume, stop handlers, the
//! process table, the host boot time and console-less tool spawning.
//!
//! The implementation is selected per OS: signals, `ps` and `sysctl`/`/proc`
//! on Unix; named events, `TerminateProcess`, Job Objects, Toolhelp32 and
//! `GetTickCount64` on Windows.

use std::path::PathBuf;

#[cfg(unix)]
pub use crate::process_unix::{
    boot_time_ms, command_no_window, configure_detached, contract_exit_code,
    detach_current_process, install_stop_handler, is_alive, is_suspended, list_processes,
    lower_priority, no_inherited_fds, own_child, resume, suspend, suspended_among, terminate,
    OwnedChildGuard, ProcessHandle,
};
#[cfg(windows)]
pub use crate::process_windows::{
    boot_time_ms, command_no_window, configure_detached, contract_exit_code,
    detach_current_process, install_stop_handler, is_alive, is_suspended, list_processes,
    lower_priority, no_inherited_fds, own_child, resume, suspend, suspended_among, terminate,
    OwnedChildGuard, ProcessHandle,
};

// `ProcessHandle` (both OSes): one process, held so that acting on it never
// reaches another process that later gets the same pid.
//
// - `ProcessHandle::open(pid)`: `NotFound` when no such process, or one that
//   has exited (Unix: a zombie; Windows: one that somebody still holds).
// - `pid()`.
// - `creation_stamp()`: the kernel's own record of the process's start as
//   an opaque `u64` (Windows: the raw `GetProcessTimes` creation FILETIME;
//   macOS: the `proc_pidinfo` start time in µs; Linux: the raw
//   `/proc/<pid>/stat` `starttime` ticks mixed with the boot id). Stamped
//   once, so clock changes never alter it. Compare stamps for **equality**
//   only, to tell "the same process" from "a later one with this pid";
//   never order them against wall-clock times.
// - `creation_time()`: the same moment as wall-clock time, for display and
//   for ruling a process *out* only (Linux derives it from the boot time,
//   which moves when the clock is stepped).
// - `wait_exit(timeout)`: `true` once the process has exited.
// - `terminate(kind)`: like [`terminate`], but on the held process only.
//
// Windows holds a process handle (`OpenProcess`): while it is open the
// process object, and so its pid, cannot be reused, and `TerminateProcess` /
// the wait act on the handle, so there is no window between check and act.
// Unix has no such handle: the pid and its creation stamp are kept, and
// every act first checks that the pid still has that stamp; a process that
// has exited, a zombie included, counts as exited. That narrows the window
// between check and `kill` to two system calls; it does not close it.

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

/// One entry of the host process table, from [`list_processes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    /// Parent pid as recorded at creation. On Windows the parent may have
    /// exited and its pid been reused; check creation order if it matters.
    pub ppid: u32,
    /// Full path of the executable when it can be read (the caller's own
    /// processes always): `proc_pidpath` on macOS, `/proc/<pid>/exe` on
    /// Linux, `QueryFullProcessImageNameW` on Windows. Otherwise empty on
    /// Unix and the bare image name (`svchost.exe`) on Windows.
    pub exe: PathBuf,
    /// The command line (`ps` `command`) on Unix; `None` on Windows.
    pub cmdline: Option<String>,
}

/// Whether `e` says only that a program can't be started just now: somebody still has
/// its file open for writing, or the system has no room for another process.
pub fn is_for_now(e: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    #[cfg(unix)]
    let codes = [
        libc::ETXTBSY,
        libc::EAGAIN,
        libc::ENOMEM,
        libc::EMFILE,
        libc::ENFILE,
    ];
    // ERROR_TOO_MANY_OPEN_FILES, _NOT_ENOUGH_MEMORY, _OUTOFMEMORY, _SHARING_VIOLATION,
    // _LOCK_VIOLATION, _NO_SYSTEM_RESOURCES, _COMMITMENT_LIMIT
    #[cfg(windows)]
    let codes = [4, 8, 14, 32, 33, 1450, 1455];
    e.kind() == ErrorKind::ExecutableFileBusy
        || e.raw_os_error().is_some_and(|c| codes.contains(&c))
}

/// Start `cmd`, whose program may have been written a moment ago; tried again for up to
/// `within` while it can't be started just now ([`is_for_now`]). On Linux a file that is
/// open for writing can't be run, and a process that another thread is spawning has a
/// copy of the writer's handle until it runs its own program.
pub fn spawn_within(
    cmd: &mut std::process::Command,
    within: std::time::Duration,
) -> std::io::Result<std::process::Child> {
    let since = std::time::Instant::now();
    loop {
        match cmd.spawn() {
            Err(e) if is_for_now(&e) && since.elapsed() < within => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            done => return done,
        }
    }
}

#[cfg(test)]
mod tests {
    /// A program that is not there is not waited for; one whose file is still being
    /// written is (only Linux refuses to run that).
    #[cfg(unix)]
    #[test]
    fn a_program_that_was_just_written_is_started() {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("p");
        let since = Instant::now();
        let none = spawn_within(&mut Command::new(&exe), Duration::from_secs(60)).unwrap_err();
        assert!(!is_for_now(&none), "{none:?}");
        assert!(since.elapsed() < Duration::from_secs(30));

        let mut open = std::fs::OpenOptions::new();
        let open = open.write(true).create(true).mode(0o755);
        let mut writer = open.open(&exe).unwrap();
        writer.write_all(b"#!/bin/sh\nexit 7\n").unwrap();
        #[cfg(target_os = "linux")]
        {
            let busy = spawn_within(&mut Command::new(&exe), Duration::ZERO).unwrap_err();
            assert!(is_for_now(&busy), "{busy:?}");
        }
        let written = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(writer);
        });
        let mut child = spawn_within(&mut Command::new(&exe), Duration::from_secs(60)).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(7));
        written.join().unwrap();
    }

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
            // Threads that start threads, all the time.
            "threads" => {
                fn next(until: Instant) {
                    if Instant::now() < until {
                        std::thread::spawn(move || next(until));
                    }
                }
                let until = Instant::now() + Duration::from_secs(60);
                (0..4).for_each(|_| next(until));
                println!("ready");
                std::thread::sleep(Duration::from_secs(60));
            }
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
        let wait_for = |want: bool| {
            // Suspension is asynchronous (signal delivery on Unix); poll.
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while is_suspended(pid).unwrap() != want && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            is_suspended(pid).unwrap()
        };
        assert!(!wait_for(false));
        suspend(pid).unwrap();
        assert!(wait_for(true));
        resume(pid).unwrap();
        assert!(!wait_for(false));
        assert_eq!(
            suspended_among(&[-1, 0, std::process::id() as i32]).unwrap(),
            Vec::<i32>::new()
        );
        assert!(!is_suspended(i32::MAX - 7).unwrap(), "no such process");
    }

    /// No thread is missed, also not one that is created while the others are
    /// suspended, and one resume lets it go on however often it was suspended.
    #[test]
    fn a_process_that_starts_threads_is_suspended_whole() {
        let stands = |pid: i32, want: bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while is_suspended(pid).unwrap() != want {
                assert!(Instant::now() < deadline, "suspended: {}", !want);
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let mut busy = spawn_helper("threads");
        wait_ready(&mut busy);
        let pid = busy.0.id() as i32;
        for round in 0..300 {
            for _ in 0..1 + round % 2 {
                suspend(pid).unwrap();
            }
            stands(pid, true);
            if round % 50 == 0 {
                std::thread::sleep(Duration::from_millis(50));
                assert!(is_suspended(pid).unwrap(), "round {round}: it goes on");
            }
            resume(pid).unwrap();
            stands(pid, false);
        }
        // Ones that are only starting, at any point of that.
        for round in 0..40 {
            let child = spawn_helper("sleep");
            std::thread::sleep(Duration::from_micros(500 * round));
            suspend(child.0.id() as i32).unwrap();
            stands(child.0.id() as i32, true);
        }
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

    #[test]
    fn a_held_process_has_a_stable_recent_creation_time() {
        let before = std::time::SystemTime::now() - Duration::from_secs(2);
        let a = spawn_helper("sleep");
        std::thread::sleep(Duration::from_millis(50));
        let b = spawn_helper("sleep");
        let ha = ProcessHandle::open(a.0.id() as i32).unwrap();
        let hb = ProcessHandle::open(b.0.id() as i32).unwrap();
        assert_eq!(ha.pid(), a.0.id() as i32);
        let (ca, cb) = (ha.creation_time().unwrap(), hb.creation_time().unwrap());
        let after = std::time::SystemTime::now() + Duration::from_secs(2);
        assert!(ca > before && ca < after, "{ca:?}");
        assert!(cb >= ca, "a later process was created later: {ca:?} {cb:?}");
        // Opened again: the same creation time.
        let again = ProcessHandle::open(a.0.id() as i32).unwrap();
        assert_eq!(again.creation_time().unwrap(), ca);
        // This process was created before both.
        let me = ProcessHandle::open(std::process::id() as i32).unwrap();
        assert!(me.creation_time().unwrap() <= ca);
        assert!(!ha.wait_exit(Duration::from_millis(50)).unwrap());
    }

    #[test]
    fn a_held_process_is_force_stopped_and_its_exit_seen_on_the_handle() {
        let mut c = spawn_helper("sleep");
        let h = ProcessHandle::open(c.0.id() as i32).unwrap();
        h.terminate(StopKind::Force).unwrap();
        // Unix: the child is a zombie until reaped; a zombie counts as exited.
        assert!(h.wait_exit(Duration::from_secs(5)).unwrap());
        let st = wait_exit(&mut c, 5);
        assert_eq!(contract_exit_code(st), EXIT_KILLED);
        // Exited: terminating again acts on nothing and is Ok.
        h.terminate(StopKind::Force).unwrap();
        assert!(h.wait_exit(Duration::ZERO).unwrap());
    }

    #[test]
    fn a_held_process_gets_its_graceful_stop() {
        let mut c = spawn_helper("wait_stop");
        wait_ready(&mut c);
        let h = ProcessHandle::open(c.0.id() as i32).unwrap();
        h.terminate(StopKind::Graceful).unwrap();
        assert!(h.wait_exit(Duration::from_secs(5)).unwrap());
        assert_eq!(wait_exit(&mut c, 5).code(), Some(0));
    }

    /// The stamp is the same on every read of one process and differs for
    /// another process; this process's own stamp reads like any other's.
    #[test]
    fn a_creation_stamp_names_one_process() {
        let a = spawn_helper("sleep");
        // Windows stamps creation at the system clock's tick (up to ~16 ms).
        std::thread::sleep(Duration::from_millis(50));
        let b = spawn_helper("sleep");
        let ha = ProcessHandle::open(a.0.id() as i32).unwrap();
        let again = ProcessHandle::open(a.0.id() as i32).unwrap();
        let hb = ProcessHandle::open(b.0.id() as i32).unwrap();
        assert_eq!(
            ha.creation_stamp().unwrap(),
            again.creation_stamp().unwrap()
        );
        assert_ne!(ha.creation_stamp().unwrap(), hb.creation_stamp().unwrap());
        let me = ProcessHandle::open(std::process::id() as i32).unwrap();
        assert_eq!(
            me.creation_stamp().unwrap(),
            ProcessHandle::open(std::process::id() as i32)
                .unwrap()
                .creation_stamp()
                .unwrap()
        );
    }

    /// Q1: the stamp's pinned encoding round-trips to the creation time
    /// (macOS: µs since the epoch; Windows: FILETIME 100 ns ticks since
    /// 1601). Linux mixes in the boot id; its encoding is pinned by
    /// `process_unix::tests::the_linux_stamp_encoding_is_pinned`.
    #[test]
    fn the_creation_stamp_encodes_the_creation_time() {
        let c = spawn_helper("sleep");
        let h = ProcessHandle::open(c.0.id() as i32).unwrap();
        let stamp = h.creation_stamp().unwrap();
        let since_epoch = h
            .creation_time()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        #[cfg(target_os = "macos")]
        assert_eq!(stamp, since_epoch.as_micros() as u64);
        #[cfg(windows)]
        assert_eq!(
            stamp,
            (since_epoch.as_nanos() / 100) as u64 + 11_644_473_600 * 10_000_000
        );
        #[cfg(target_os = "linux")]
        let _ = (stamp, since_epoch);
    }

    /// Manual check (ignored): print the creation stamp of the process
    /// `NANOSB_STAMP_PID` names, as `stamp=<n> created=<time>`. Used to
    /// confirm on Windows that a clock step leaves the stamp unchanged.
    #[test]
    #[ignore = "manual check: needs NANOSB_STAMP_PID"]
    fn print_creation_stamp() {
        let pid: i32 = std::env::var("NANOSB_STAMP_PID").unwrap().parse().unwrap();
        let h = ProcessHandle::open(pid).unwrap();
        println!(
            "stamp={} created={:?}",
            h.creation_stamp().unwrap(),
            h.creation_time().unwrap()
        );
    }

    /// Also while somebody, such as the one who started it, still holds it.
    #[test]
    fn a_process_that_has_exited_is_not_found() {
        let mut c = spawn_helper("sleep");
        let pid = c.0.id() as i32;
        let held = ProcessHandle::open(pid).unwrap();
        c.0.kill().unwrap();
        c.0.wait().unwrap();
        let err = ProcessHandle::open(pid).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
        assert!(held.wait_exit(Duration::ZERO).unwrap());
    }

    #[test]
    fn opening_a_missing_process_is_not_found() {
        let err = ProcessHandle::open(i32::MAX - 7).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
        assert!(ProcessHandle::open(0).is_err());
        assert!(ProcessHandle::open(-1).is_err());
    }

    #[test]
    fn list_contains_self() {
        let me = std::process::id();
        let procs = list_processes().unwrap();
        let mine = procs
            .iter()
            .find(|p| p.pid == me)
            .unwrap_or_else(|| panic!("pid {me} missing from {} processes", procs.len()));
        let exe = std::env::current_exe().unwrap();
        assert_eq!(
            mine.exe.file_name(),
            exe.file_name(),
            "exe {}",
            mine.exe.display()
        );
        assert!(mine.ppid != 0 && mine.ppid != me, "ppid {}", mine.ppid);
        assert!(
            procs.iter().any(|p| p.pid == mine.ppid),
            "parent {} listed",
            mine.ppid
        );
        #[cfg(unix)]
        {
            let cmd = mine.cmdline.as_deref().expect("cmdline on Unix");
            let name = exe.file_name().unwrap().to_string_lossy();
            assert!(cmd.contains(name.as_ref()), "cmdline {cmd}");
        }
        #[cfg(windows)]
        assert!(mine.exe.is_absolute(), "exe {}", mine.exe.display());
    }

    #[test]
    fn list_includes_a_running_child_with_its_parent() {
        let c = spawn_helper("sleep");
        let pid = c.0.id();
        let procs = list_processes().unwrap();
        let child = procs.iter().find(|p| p.pid == pid).expect("child listed");
        assert_eq!(child.ppid, std::process::id());
    }

    #[test]
    fn list_survives_exiting_children() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let spawner = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    let mut cmd = short_lived();
                    cmd.stdout(Stdio::null()).stderr(Stdio::null());
                    cmd.spawn().unwrap().wait().unwrap();
                }
                stop.store(true, Ordering::SeqCst);
            })
        };
        let mut scans = 0;
        while !stop.load(Ordering::SeqCst) {
            let procs = list_processes().expect("listing while children exit");
            assert!(procs.iter().any(|p| p.pid == std::process::id()));
            scans += 1;
        }
        spawner.join().unwrap();
        assert!(scans > 0);
    }

    #[cfg(unix)]
    fn short_lived() -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", "exit 0"]);
        c
    }

    #[cfg(windows)]
    fn short_lived() -> Command {
        let mut c = Command::new("cmd");
        c.args(["/C", "exit 0"]);
        c
    }

    #[test]
    fn boot_time_is_in_the_past_and_stable() {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let a = boot_time_ms().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let b = boot_time_ms().unwrap();
        assert!(a < now_ms, "boot {a} not before now {now_ms}");
        // 2020-01-01: a real clock, not a near-zero uptime-based value.
        assert!(a > 1_577_836_800_000, "boot {a}");
        assert!(a.abs_diff(b) < 1_000, "boot time moved: {a} vs {b}");
    }

    #[test]
    fn command_no_window_keeps_the_exit_code() {
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.args(["-c", "exit 3"]);
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/C", "exit 3"]);
            c
        };
        command_no_window(&mut cmd);
        let st = cmd.status().unwrap();
        assert_eq!(st.code(), Some(3));
    }

    #[cfg(windows)]
    #[test]
    fn command_no_window_child_has_no_console() {
        // A CREATE_NO_WINDOW child runs without a console: `GetConsoleWindow`
        // is null. Checked from inside the child through PowerShell.
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Add-Type -Name W -Namespace N -MemberDefinition \
             '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; \
             if ([N.W]::GetConsoleWindow() -eq [System.IntPtr]::Zero) { exit 0 } else { exit 9 }",
        ]);
        command_no_window(&mut cmd);
        assert_eq!(cmd.status().unwrap().code(), Some(0));
    }
}
