//! Stopping a sandbox whose supervisor does not answer.
//!
//! Stop / Kill / Remove / Recreate go through the helper, which forwards
//! them to the sandbox's own control socket. That fails in two ways
//! ([`should_force`]): the socket refuses the connection (a supervisor that
//! died and left a stale socket and a `running` state behind, or an older
//! one that serves no socket while it starts), which the helper answers with
//! `invalid_state` "… is not running (Connection refused …)"; or the
//! supervisor accepts but never answers, so the request times out. The
//! request used to stop there with the raw text.
//!
//! [`force_stop`] is the fallback: it reads the processes `state.json`
//! records and stops **only** those, and only after checking they are this
//! sandbox's:
//!
//! - the supervisor (`supervisor_pid`) only when its command line is
//!   `… __supervise <sandbox> …`;
//! - its VM (`internal-boot-vm`) and network (`gvproxy`) processes only as
//!   children of that verified supervisor.
//!
//! The supervisor gets `SIGTERM` first (its own clean shutdown: VM stopped,
//! state written, socket removed) and [`TERM_GRACE`]; then the process table
//! is read again and only the processes that still pass those checks (a
//! child still under that supervisor, or the same pid with the same command
//! line) get `SIGKILL`. A state that still says the sandbox runs (same
//! supervisor, same start) is then recorded `stopped` (exit code 137), the
//! way the runtime's own reconcile records a dead VM, and the socket
//! removed if nothing answers on it.
//! When no live process is this sandbox's, nothing is signalled: the state
//! is recorded `stopped` and the caller goes on as for a stopped sandbox.

use std::path::Path;
use std::time::{Duration, Instant};

use nanosb_host::supervisor::{SandboxState, SupervisorState};

use crate::error::{ApiError, ApiErrorCode};

/// How long the supervisor has to stop cleanly after `SIGTERM`.
pub const TERM_GRACE: Duration = Duration::from_secs(5);
/// How long `SIGKILL`ed processes have to disappear.
pub const KILL_GRACE: Duration = Duration::from_secs(3);

/// How [`force_stop`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forced {
    /// No live process was this sandbox's: it was not running.
    NothingRunning,
    /// Its supervisor (and VM) were stopped by signal.
    Stopped,
}

/// One process on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    pub command: String,
}

/// The host's processes (a seam for the tests).
pub trait Processes {
    /// Live processes (zombies left out).
    fn list(&self) -> Vec<Proc>;
    fn signal(&self, pid: i32, signal: i32);
}

/// [`Processes`] of this host: `ps` and `kill(2)`.
pub struct SystemProcesses;

impl Processes for SystemProcesses {
    fn list(&self) -> Vec<Proc> {
        let out = match std::process::Command::new("ps")
            .args(["-A", "-ww", "-o", "pid=,ppid=,stat=,command="])
            .output()
        {
            Ok(o) if o.status.success() => o.stdout,
            Ok(o) => {
                eprintln!("nanosb-desktop: ps failed: {}", o.status);
                return Vec::new();
            }
            Err(e) => {
                eprintln!("nanosb-desktop: ps failed: {e}");
                return Vec::new();
            }
        };
        parse_ps(&String::from_utf8_lossy(&out))
    }

    fn signal(&self, pid: i32, signal: i32) {
        if pid > 1 {
            // SAFETY: kill(2) with a pid > 1 and a plain signal number.
            unsafe {
                libc::kill(pid, signal);
            }
        }
    }
}

/// `ps -o pid=,ppid=,stat=,command=` lines, zombies (`Z…`) left out.
pub fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut rest = line.trim_start();
            let mut field = || {
                let end = rest.find(char::is_whitespace)?;
                let (f, r) = rest.split_at(end);
                rest = r.trim_start();
                Some(f)
            };
            let pid = field()?.parse().ok()?;
            let ppid = field()?.parse().ok()?;
            let stat = field()?;
            (!stat.starts_with('Z')).then(|| Proc {
                pid,
                ppid,
                command: rest.trim_end().to_string(),
            })
        })
        .collect()
}

/// Whether `command` is the supervisor of `sandbox` (`… __supervise <sandbox> …`).
pub fn is_supervisor_of(command: &str, sandbox: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words
        .windows(2)
        .any(|w| w[0] == "__supervise" && w[1] == sandbox)
}

/// Whether `command` is a supervisor's VM or network child.
fn is_sandbox_child(command: &str) -> bool {
    command
        .split_whitespace()
        .any(|w| w == "internal-boot-vm" || w.ends_with("/gvproxy") || w == "gvproxy")
}

/// The words for a sandbox that was stopped this way.
pub fn forced_notice(sandbox: &str) -> String {
    format!("{sandbox} stopped answering, so it was stopped by force.")
}

fn read_state(dir: &Path) -> Option<SupervisorState> {
    std::fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Record `stopped` for the state `before` described, unless `state.json`
/// changed meanwhile (a new supervisor, or the old one's own final write):
/// the file is checked when read and again, byte for byte, right before the
/// new one replaces it. The socket is removed only when nothing answers on
/// it.
fn record_stopped(dir: &Path, before: &SupervisorState) -> Result<(), ApiError> {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("state.json");
    let Ok(raw) = std::fs::read(&path) else {
        return Ok(());
    };
    match serde_json::from_slice::<SupervisorState>(&raw) {
        Ok(now)
            if now.state.is_active()
                && now.supervisor_pid == before.supervisor_pid
                && now.started_at == before.started_at => {}
        _ => return Ok(()),
    }
    let stopped = SupervisorState {
        state: SandboxState::Stopped,
        pid: None,
        exit_code: Some(137),
        exited_at_ms: Some(now_ms()),
        supervisor_pid: None,
        boot: None,
        failure: None,
        exec_ready: false,
        ..before.clone()
    };
    let json = serde_json::to_string_pretty(&stopped)
        .map_err(|e| ApiError::internal(format!("could not record the stop: {e}")))?;
    let tmp = dir.join("state.json.force-stop.tmp");
    let failed = |e: std::io::Error| ApiError::internal(format!("could not record the stop: {e}"));
    std::fs::write(&tmp, json)
        .and_then(|()| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)))
        .map_err(failed)?;
    if std::fs::read(&path).ok().as_deref() != Some(raw.as_slice()) {
        // Someone wrote it meanwhile: theirs stands.
        let _ = std::fs::remove_file(&tmp);
        return Ok(());
    }
    std::fs::rename(&tmp, &path).map_err(failed)?;
    let sock = dir.join("control.sock");
    match std::os::unix::net::UnixStream::connect(&sock) {
        // Served: it is not the dead supervisor's.
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    match std::fs::remove_file(&sock) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ApiError::internal(format!(
            "could not remove the stale control socket: {e}"
        ))),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether none of `procs_before` is still there (same pid, same command
/// line: a reused pid is another process).
fn all_gone(procs: &dyn Processes, before: &[Proc], within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        let live = procs.list();
        if !before.iter().any(|b| {
            live.iter()
                .any(|l| l.pid == b.pid && l.command == b.command)
        }) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Of `children` (seen under supervisor `sup` before it was signalled),
/// those still there: under `sup`, or the same pid with the same command.
fn still_children(live: &[Proc], sup: i32, children: &[Proc]) -> Vec<i32> {
    children
        .iter()
        .filter(|c| {
            live.iter()
                .any(|l| l.pid == c.pid && (l.ppid == sup || l.command == c.command))
        })
        .map(|c| c.pid)
        .collect()
}

/// Stop sandbox `name` (folder `dir`) whose supervisor did not answer: see
/// the module docs. `term_grace` / `kill_grace` are [`TERM_GRACE`] /
/// [`KILL_GRACE`] outside the tests.
pub fn force_stop(
    dir: &Path,
    name: &str,
    procs: &dyn Processes,
    term_grace: Duration,
    kill_grace: Duration,
) -> Result<Forced, ApiError> {
    let Some(state) = read_state(dir) else {
        return Ok(Forced::NothingRunning);
    };
    if !state.state.is_active() {
        return Ok(Forced::NothingRunning);
    }
    let live = procs.list();
    let supervisor = state
        .supervisor_pid
        .and_then(|pid| live.iter().find(|p| p.pid == pid))
        .filter(|p| is_supervisor_of(&p.command, name))
        .cloned();
    let Some(sup) = supervisor else {
        record_stopped(dir, &state)?;
        return Ok(Forced::NothingRunning);
    };
    // Its children now: once it is gone they are re-parented.
    let children: Vec<Proc> = live
        .iter()
        .filter(|p| p.ppid == sup.pid && is_sandbox_child(&p.command))
        .cloned()
        .collect();
    eprintln!(
        "nanosb-desktop: {name} did not answer; stopping supervisor {} by signal",
        sup.pid
    );
    procs.signal(sup.pid, libc::SIGTERM);
    let mut all = children.clone();
    all.push(sup.clone());
    if !all_gone(procs, &all, term_grace) {
        // Read the table again: signal only what still passes the checks.
        let live = procs.list();
        for c in still_children(&live, sup.pid, &children) {
            procs.signal(c, libc::SIGKILL);
        }
        if live
            .iter()
            .any(|l| l.pid == sup.pid && is_supervisor_of(&l.command, name))
        {
            procs.signal(sup.pid, libc::SIGKILL);
        }
        if !all_gone(procs, &all, kill_grace) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{name} stopped answering and could not be stopped. Try again."),
            ));
        }
    }
    record_stopped(dir, &state)?;
    Ok(Forced::Stopped)
}

/// Whether the helper's answer `e` to a stop/kill means the sandbox's own
/// socket did not answer: `invalid_state` (the helper's "not running": the
/// socket refused the connection) or a timeout (it accepted and never
/// answered). A helper that cannot be reached is not one of them.
pub fn should_force(e: &nanosb_client::Error) -> bool {
    use nanosb_client::Error;
    use nanosb_protocol::ErrorCode;
    match e {
        Error::Protocol(p) => matches!(p.code, ErrorCode::InvalidState | ErrorCode::Timeout),
        Error::Timeout(_) => true,
        Error::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        _ => false,
    }
}

/// After the helper answered `e` to a stop/kill of `name`: when the sandbox
/// did not answer ([`should_force`]), [`force_stop`] it; any other error is
/// returned as is.
pub fn after_refused(name: &str, e: nanosb_client::Error) -> Result<Forced, ApiError> {
    if !should_force(&e) {
        return Err(e.into());
    }
    let dir = nanosb_host::supervisor::sandboxes_root().join(name);
    force_stop(&dir, name, &SystemProcesses, TERM_GRACE, KILL_GRACE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A process table that obeys signals: `SIGKILL` always ends a
    /// process, `SIGTERM` only those in `term_ends` (with their children).
    struct FakeProcs {
        procs: RefCell<Vec<Proc>>,
        term_ends: Vec<i32>,
        signals: RefCell<Vec<(i32, i32)>>,
    }

    impl Processes for FakeProcs {
        fn list(&self) -> Vec<Proc> {
            self.procs.borrow().clone()
        }
        fn signal(&self, pid: i32, signal: i32) {
            self.signals.borrow_mut().push((pid, signal));
            if signal == libc::SIGKILL {
                self.procs.borrow_mut().retain(|p| p.pid != pid);
            } else if self.term_ends.contains(&pid) {
                // A clean shutdown takes its VM and network with it.
                self.procs
                    .borrow_mut()
                    .retain(|p| p.pid != pid && p.ppid != pid);
            }
        }
    }

    fn p(pid: i32, ppid: i32, command: &str) -> Proc {
        Proc {
            pid,
            ppid,
            command: command.into(),
        }
    }

    fn sandbox(state: &str, supervisor: i32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            format!(
                r#"{{"sandbox_name":"box","state":"{state}","pid":20,"exit_code":null,"started_at":"t","config_hash":"h","supervisor_pid":{supervisor}}}"#
            ),
        )
        .unwrap();
        // A stale socket file.
        drop(std::os::unix::net::UnixListener::bind(dir.path().join("control.sock")).unwrap());
        dir
    }

    fn table(term_ends: Vec<i32>) -> FakeProcs {
        FakeProcs {
            procs: RefCell::new(vec![
                p(
                    10,
                    1,
                    "/x/nanosb-runtime __supervise box {\"name\":\"box\"} --timeout-secs 0",
                ),
                p(20, 10, "/x/nanosb-runtime internal-boot-vm"),
                p(
                    21,
                    10,
                    "/h/.nanosandbox/bin/gvproxy --listen-vfkit unixgram:///tmp/a",
                ),
                p(
                    30,
                    1,
                    "/x/nanosb-runtime __supervise other {} --timeout-secs 0",
                ),
                p(31, 30, "/x/nanosb-runtime internal-boot-vm"),
            ]),
            term_ends,
            signals: RefCell::new(Vec::new()),
        }
    }

    const SHORT: Duration = Duration::from_millis(200);

    fn state_of(dir: &Path) -> SupervisorState {
        read_state(dir).unwrap()
    }

    #[test]
    fn a_supervisor_that_ends_on_sigterm_is_not_killed() {
        let dir = sandbox("running", 10);
        let procs = table(vec![10]);
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(*procs.signals.borrow(), vec![(10, libc::SIGTERM)]);
        // The other sandbox is untouched.
        assert_eq!(
            procs.list().iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![30, 31]
        );
        let st = state_of(dir.path());
        assert_eq!(st.state, SandboxState::Stopped);
        assert_eq!(st.supervisor_pid, None);
        assert!(!dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_wedged_supervisor_and_its_vm_are_killed_only_they() {
        let dir = sandbox("starting", 10);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        let sent = procs.signals.borrow().clone();
        assert_eq!(
            sent,
            vec![
                (10, libc::SIGTERM),
                (20, libc::SIGKILL),
                (21, libc::SIGKILL),
                (10, libc::SIGKILL)
            ]
        );
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        assert_eq!(state_of(dir.path()).exit_code, Some(137));
    }

    #[test]
    fn a_recorded_pid_that_is_another_process_is_never_signalled() {
        // pid 30 is another sandbox's supervisor (a reused pid).
        let dir = sandbox("running", 30);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        // A dead supervisor: nothing to signal either.
        let dir = sandbox("running", 99);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
    }

    #[test]
    fn a_stopped_sandbox_is_left_alone() {
        let dir = sandbox("stopped", 10);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        assert!(dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_refused_or_unanswered_request_falls_back_a_missing_helper_does_not() {
        use nanosb_client::Error;
        use nanosb_protocol::ProtocolError;
        assert!(should_force(&Error::Protocol(
            ProtocolError::invalid_state(
                "sandbox 'box' is not running (Connection refused (os error 61))"
            )
        )));
        assert!(should_force(&Error::Io(std::io::Error::from(
            std::io::ErrorKind::WouldBlock
        ))));
        assert!(should_force(&Error::Timeout("no answer".into())));
        assert!(!should_force(&Error::Connect("helper.sock".into())));
        assert!(!should_force(&Error::Protocol(ProtocolError::not_found(
            "box"
        ))));
        let e = after_refused("box", Error::Connect("helper.sock".into())).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::RuntimeUnavailable);
    }

    /// Between SIGTERM and SIGKILL the supervisor exits and its pids are
    /// reused: nothing that no longer passes the checks is killed.
    #[test]
    fn processes_are_checked_again_before_sigkill() {
        struct Reused {
            calls: RefCell<u32>,
            signals: RefCell<Vec<(i32, i32)>>,
        }
        impl Processes for Reused {
            fn list(&self) -> Vec<Proc> {
                let n = {
                    let mut c = self.calls.borrow_mut();
                    *c += 1;
                    *c
                };
                if n == 1 {
                    // Before SIGTERM: the sandbox's own processes.
                    vec![
                        p(10, 1, "/x/nanosb-runtime __supervise box {}"),
                        p(20, 10, "/x/nanosb-runtime internal-boot-vm"),
                        p(21, 10, "/x/gvproxy --listen-vfkit unixgram:///tmp/a"),
                    ]
                } else {
                    // Afterwards: 10 and 21 are other programs now; 20 is
                    // still the VM, re-parented.
                    vec![
                        p(10, 1, "/usr/bin/vim notes.txt"),
                        p(20, 1, "/x/nanosb-runtime internal-boot-vm"),
                        p(21, 1, "/usr/bin/top"),
                    ]
                }
            }
            fn signal(&self, pid: i32, signal: i32) {
                self.signals.borrow_mut().push((pid, signal));
            }
        }
        let dir = sandbox("running", 10);
        let procs = Reused {
            calls: RefCell::new(0),
            signals: RefCell::new(Vec::new()),
        };
        // 20 never goes away here, so the stop is reported as failed.
        assert!(force_stop(dir.path(), "box", &procs, SHORT, SHORT).is_err());
        assert_eq!(
            *procs.signals.borrow(),
            vec![(10, libc::SIGTERM), (20, libc::SIGKILL)]
        );
    }

    #[test]
    fn the_stop_is_not_recorded_over_a_newer_state_nor_a_served_socket_removed() {
        let dir = sandbox("running", 99);
        let before = state_of(dir.path());
        // A new supervisor started meanwhile and serves the socket.
        std::fs::remove_file(dir.path().join("control.sock")).unwrap();
        let _live =
            std::os::unix::net::UnixListener::bind(dir.path().join("control.sock")).unwrap();
        let mut newer = before.clone();
        newer.supervisor_pid = Some(1234);
        newer.started_at = "later".into();
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&newer).unwrap(),
        )
        .unwrap();
        record_stopped(dir.path(), &before).unwrap();
        assert_eq!(state_of(dir.path()), newer);
        // Same state as before, but a live socket: the state is recorded,
        // the socket kept.
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&before).unwrap(),
        )
        .unwrap();
        record_stopped(dir.path(), &before).unwrap();
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        assert!(std::os::unix::net::UnixStream::connect(dir.path().join("control.sock")).is_ok());
    }

    #[test]
    fn ps_lines_are_read_and_zombies_dropped() {
        let text = "  10     1 Ss   /x/nanosb-runtime __supervise box {\"a\": 1}\n  20    10 Z    (nanosb-runtime)\n 21 10 S /bin/gvproxy -listen unix:///tmp/x\n";
        assert_eq!(
            parse_ps(text),
            vec![
                p(10, 1, "/x/nanosb-runtime __supervise box {\"a\": 1}"),
                p(21, 10, "/bin/gvproxy -listen unix:///tmp/x"),
            ]
        );
        assert!(is_supervisor_of("/x/nanosb __supervise box {}", "box"));
        assert!(!is_supervisor_of("/x/nanosb __supervise box-2 {}", "box"));
        assert!(!is_supervisor_of("/x/editor box __supervise", "box"));
    }

    /// The real process table: a stand-in "supervisor" (a shell whose
    /// command line names the sandbox) that ignores SIGTERM, with a VM
    /// child, is killed with its child; an unrelated process is not.
    #[test]
    fn system_processes_kill_a_wedged_supervisor_and_its_child() {
        use std::process::{Command, Stdio};
        let script = "trap '' TERM; sh -c 'trap \"\" TERM; while :; do sleep 0.1; done' internal-boot-vm & while :; do sleep 0.1; done";
        let mut sup = Command::new("sh")
            .args(["-c", script, "__supervise", "__supervise", "fs-test-box"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut bystander = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = sup.id() as i32;
        // Wait for the child to appear.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !SystemProcesses
            .list()
            .iter()
            .any(|p| p.ppid == pid && is_sandbox_child(&p.command))
        {
            assert!(Instant::now() < deadline, "child never started");
            std::thread::sleep(Duration::from_millis(50));
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            format!(
                r#"{{"sandbox_name":"fs-test-box","state":"running","pid":null,"exit_code":null,"started_at":"t","config_hash":"h","supervisor_pid":{pid}}}"#
            ),
        )
        .unwrap();
        let r = force_stop(
            dir.path(),
            "fs-test-box",
            &SystemProcesses,
            Duration::from_millis(300),
            Duration::from_secs(3),
        );
        let _ = sup.wait();
        assert_eq!(r.unwrap(), Forced::Stopped);
        assert!(!SystemProcesses.list().iter().any(|p| p.ppid == pid));
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "bystander untouched"
        );
        let _ = bystander.kill();
        let _ = bystander.wait();
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
    }
}
