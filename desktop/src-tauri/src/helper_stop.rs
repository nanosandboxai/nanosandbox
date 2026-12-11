//! Stop the `nanosb-runtime` helper that serves this app's socket.
//!
//! The process is found from the socket itself (the peer of a connection to
//! `$NANOSB_HOME/helper.sock`: `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on
//! Linux), so only the helper on this app's `$NANOSB_HOME` is ever signalled,
//! never a process found by name. It gets `SIGTERM` (the helper has no
//! handler: it exits at once) and, if it still serves after
//! [`STOP_GRACE`], `SIGKILL`.
//!
//! Sandboxes survive: each sandbox's supervisor calls `setsid` at start and is
//! a separate process the helper only spawned (it keeps no handle, no state
//! in memory — `list` reads `$NANOSB_HOME/sandboxes`), so stopping the helper
//! signals only its own pid. The next helper sees the same sandboxes.
//! Streams proxied through the old helper (terminals, log follows) end and
//! are reopened.

use std::collections::HashSet;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::ApiError;
use crate::runtime_mgr;

/// How long the helper gets to exit after `SIGTERM`.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
/// The same, when the app quits (it should not hang on the way out).
pub const QUIT_GRACE: Duration = Duration::from_secs(1);
const POLL: Duration = Duration::from_millis(50);
/// The most [`other_clients`] may take, `lsof` runs and the wait for
/// connections that just closed (the helper drops a connection when it
/// reads its end) included.
pub const CLIENTS_DEADLINE: Duration = Duration::from_secs(1);
const LSOF: &str = "/usr/sbin/lsof";

/// Finds and stops the helper on a socket (faked in tests).
pub trait Stopper: Sync {
    /// Stop whatever serves `socket`; `Ok` once nothing accepts there.
    fn stop(&self, socket: &Path) -> Result<(), ApiError>;
    /// The pid of the process serving `socket`, if one accepts there.
    fn serving_pid(&self, socket: &Path) -> Option<i32>;
    /// How many connections to the helper `helper_pid` on `socket` come from
    /// other processes than this app (CLI, TUI, SDKs, another app
    /// instance). `None` when it cannot tell.
    fn other_clients(&self, socket: &Path, helper_pid: i32) -> Option<usize>;
}

/// The pid of the process that accepted a connection on `socket`.
pub fn peer_pid(socket: &Path) -> std::io::Result<i32> {
    // A server that closes at once can leave nothing to ask: try again.
    let mut last = None;
    for _ in 0..3 {
        let stream = UnixStream::connect(socket)?;
        match peer_pid_of(&stream) {
            Ok(pid) => return Ok(pid),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no peer")))
}

#[cfg(target_os = "macos")]
fn peer_pid_of(stream: &UnixStream) -> std::io::Result<i32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: a valid fd, and `pid`/`len` describe a writable pid_t.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(pid)
}

#[cfg(target_os = "linux")]
fn peer_pid_of(stream: &UnixStream) -> std::io::Result<i32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid fd, and `cred`/`len` describe a writable ucred.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(cred.pid)
}

/// The real [`Stopper`]: `SIGTERM` to the socket's peer, then `SIGKILL`
/// after [`STOP_GRACE`].
pub struct SignalStopper;

impl Stopper for SignalStopper {
    fn stop(&self, socket: &Path) -> Result<(), ApiError> {
        signal_stop(socket, STOP_GRACE)
    }

    fn serving_pid(&self, socket: &Path) -> Option<i32> {
        serving_pid(socket)
    }

    fn other_clients(&self, socket: &Path, helper_pid: i32) -> Option<usize> {
        other_clients(socket, helper_pid)
    }
}

/// [`SignalStopper`] with the short [`QUIT_GRACE`], for the app's exit.
pub struct QuitStopper;

impl Stopper for QuitStopper {
    fn stop(&self, socket: &Path) -> Result<(), ApiError> {
        signal_stop(socket, QUIT_GRACE)
    }

    fn serving_pid(&self, socket: &Path) -> Option<i32> {
        serving_pid(socket)
    }

    fn other_clients(&self, socket: &Path, helper_pid: i32) -> Option<usize> {
        other_clients(socket, helper_pid)
    }
}

fn serving_pid(socket: &Path) -> Option<i32> {
    if !runtime_mgr::is_listening(socket, Duration::from_millis(300)) {
        return None;
    }
    peer_pid(socket).ok()
}

fn signal_stop(socket: &Path, term_grace: Duration) -> Result<(), ApiError> {
    let probe = Duration::from_millis(300);
    if !runtime_mgr::is_listening(socket, probe) {
        return Ok(());
    }
    let pid = peer_pid(socket).map_err(|e| {
        ApiError::runtime_unavailable(format!(
            "cannot tell which process serves {}: {e}",
            socket.display()
        ))
    })?;
    if pid <= 1 || pid == std::process::id() as i32 {
        return Err(ApiError::runtime_unavailable(format!(
            "refusing to stop process {pid} serving {}",
            socket.display()
        )));
    }
    for (signal, grace) in [
        (libc::SIGTERM, term_grace),
        (libc::SIGKILL, Duration::from_secs(2)),
    ] {
        // SAFETY: plain kill(2) on the pid that serves our socket.
        if unsafe { libc::kill(pid, signal) } != 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::ESRCH) {
                return Err(ApiError::runtime_unavailable(format!(
                    "cannot stop the runtime helper (pid {pid}): {e}"
                )));
            }
        }
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !runtime_mgr::is_listening(socket, probe) {
                return Ok(());
            }
            std::thread::sleep(POLL);
        }
    }
    Err(ApiError::runtime_unavailable(format!(
        "the runtime helper (pid {pid}) did not stop"
    )))
}

/// Connections to the helper from other processes than this one, read from
/// `lsof` (macOS). The protocol has no client count, so this looks at the
/// sockets: the helper holds one socket per connection, each bound to the
/// socket's path (plus its listening socket), and this app's own client
/// sockets name the helper's end they connect to (`->0x…`). Polls briefly:
/// a connection that just closed (the one [`peer_pid`] made) lingers until
/// the helper reads its end. Bounded by [`CLIENTS_DEADLINE`] in all (it runs
/// while the app quits): `lsof` gets `-b` (no blocking kernel calls) and is
/// killed when time runs out. `None` when `lsof` is missing, too slow or
/// shows nothing for the helper, and always on Linux (its `lsof` does not
/// show the peer of a Unix socket): the quit policy then leaves the helper
/// running.
pub fn other_clients(socket: &Path, helper_pid: i32) -> Option<usize> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    other_clients_with(Path::new(LSOF), socket, helper_pid, CLIENTS_DEADLINE)
}

/// [`other_clients`] with the `lsof` program and the time budget as seams.
fn other_clients_with(
    lsof: &Path,
    socket: &Path,
    helper_pid: i32,
    budget: Duration,
) -> Option<usize> {
    let me = std::process::id() as i32;
    let deadline = Instant::now() + budget;
    let mut last: Option<usize> = None;
    loop {
        let mut cmd = std::process::Command::new(lsof);
        cmd.args(["-b", "-nP", "-w", "-a", "-U", "-F", "pfdn", "-p"])
            .arg(format!("{helper_pid},{me}"));
        // lsof exits 1 when a listed pid has no matching file: read anyway.
        // A re-run cut off by the deadline keeps the count already seen
        // (still > 0: the helper is left running either way).
        let Some(text) = run_until(cmd, deadline) else {
            return last;
        };
        let n = count_other_clients(&text, socket, helper_pid, me)?;
        last = Some(n);
        if n == 0 || Instant::now() + Duration::from_millis(100) >= deadline {
            return Some(n);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Run `cmd` and return its stdout, or `None` when it cannot start or has
/// not exited by `deadline` (it is killed and reaped).
fn run_until(mut cmd: std::process::Command, deadline: Instant) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a full pipe never stalls the child.
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        stdout.read_to_string(&mut out).map(|_| out)
    });
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(POLL),
            Ok(None) | Err(_) => {
                if let Err(e) = child.kill() {
                    eprintln!("nanosb-desktop: cannot stop a slow lsof: {e}");
                }
                if let Err(e) = child.wait() {
                    eprintln!("nanosb-desktop: cannot reap lsof: {e}");
                }
                return None;
            }
        }
    }
    reader.join().ok()?.ok()
}

/// Parse `lsof -F pfdn` output (see [`other_clients`]): the helper's sockets
/// named `socket` minus its listening socket minus the ones this process
/// (`me`) is connected to. `None` when the helper shows no such socket.
pub fn count_other_clients(lsof: &str, socket: &Path, helper: i32, me: i32) -> Option<usize> {
    let names: Vec<String> = {
        let mut v = vec![socket.display().to_string()];
        if let Ok(c) = socket.canonicalize() {
            v.push(c.display().to_string());
        }
        v
    };
    let mut pid = 0;
    let mut dev: Option<&str> = None;
    let mut helper_devs: HashSet<&str> = HashSet::new();
    let mut mine: Vec<&str> = Vec::new();
    for line in lsof.lines() {
        let (tag, value) = line.split_at(line.len().min(1));
        match tag {
            "p" => {
                pid = value.parse().unwrap_or(0);
                dev = None;
            }
            "f" => dev = None,
            "d" => dev = Some(value),
            "n" => {
                if pid == helper && names.iter().any(|n| n == value) {
                    if let Some(d) = dev {
                        helper_devs.insert(d);
                    }
                } else if pid == me {
                    if let Some(target) = value.strip_prefix("->") {
                        mine.push(target);
                    }
                }
            }
            _ => {}
        }
    }
    if helper_devs.is_empty() {
        return None;
    }
    let ours = mine.iter().filter(|t| helper_devs.contains(*t)).count();
    // One of the helper's sockets is the listening one.
    Some((helper_devs.len() - 1).saturating_sub(ours))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_pid_is_the_listening_process() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let accept = std::thread::spawn(move || listener.accept().map(|_| ()));
        assert_eq!(peer_pid(&socket).unwrap(), std::process::id() as i32);
        accept.join().unwrap().unwrap();
    }

    #[test]
    fn lsof_counts_the_helpers_connections_but_ours() {
        let socket = Path::new("/h/helper.sock");
        // Helper 10: listening socket + 3 connections; this app (20) holds
        // two of them, another client (30) the third.
        let out = "p10\nf3\nd0xaaa\nn/h/helper.sock\nf4\nd0xb1\nn/h/helper.sock\n\
                   f5\nd0xb2\nn/h/helper.sock\nf6\nd0xb3\nn/h/helper.sock\n\
                   f7\nd0xccc\nn->0xsup\n\
                   p20\nf9\nd0xc1\nn->0xb1\nf10\nd0xc2\nn->0xb2\nf11\nd0xc9\nn->0xelse\n";
        assert_eq!(count_other_clients(out, socket, 10, 20), Some(1));
        // Only ours: nobody else.
        let only_ours = "p10\nf3\nd0xaaa\nn/h/helper.sock\nf4\nd0xb1\nn/h/helper.sock\n\
                         p20\nf9\nd0xc1\nn->0xb1\n";
        assert_eq!(count_other_clients(only_ours, socket, 10, 20), Some(0));
        // Just the listener.
        assert_eq!(
            count_other_clients("p10\nf3\nd0xaaa\nn/h/helper.sock\n", socket, 10, 20),
            Some(0)
        );
        // The helper shows no socket at that path: cannot tell.
        assert_eq!(
            count_other_clients("p10\nf3\nd0x1\nn/other.sock\n", socket, 10, 20),
            None
        );
        assert_eq!(count_other_clients("", socket, 10, 20), None);
    }

    /// Live on macOS: a listener in this process stands in for the helper;
    /// a `python3` child connected to it is another client.
    #[test]
    fn other_clients_sees_another_process() {
        if !cfg!(target_os = "macos") {
            assert_eq!(other_clients(Path::new("/x"), 1), None, "unknown on Linux");
            return;
        }
        if std::process::Command::new("python3")
            .arg("-V")
            .output()
            .is_err()
        {
            eprintln!("skipped: python3 is not available");
            return;
        }
        let dir = tempfile::Builder::new()
            .prefix("nsbq")
            .tempdir_in("/tmp")
            .unwrap();
        let socket = dir.path().join("h.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let me = std::process::id() as i32;
        assert_eq!(other_clients(&socket, me), Some(0), "only the listener");
        let mut child = std::process::Command::new("python3")
            .args([
                "-c",
                "import socket,sys,time\ns=socket.socket(socket.AF_UNIX)\ns.connect(sys.argv[1])\nprint('ok',flush=True)\ntime.sleep(30)",
            ])
            .arg(&socket)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (_conn, _) = listener.accept().unwrap();
        // The helper's accepted socket and the child's end: one other client.
        // (Our own process is the "helper" here, so its accepted socket is
        // counted, and the child is not this process.)
        assert_eq!(other_clients(&socket, me), Some(1));
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// A script standing in for `lsof`.
    fn fake_lsof(dir: &Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("lsof");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn a_slow_lsof_is_killed_and_counts_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let lsof = fake_lsof(dir.path(), "exec sleep 30");
        let t = Instant::now();
        let n = other_clients_with(
            &lsof,
            Path::new("/h/helper.sock"),
            10,
            Duration::from_millis(300),
        );
        assert_eq!(n, None, "unknown: the helper is left running");
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    #[test]
    fn lsof_output_is_read_through_the_seam() {
        let dir = tempfile::tempdir().unwrap();
        let lsof = fake_lsof(
            dir.path(),
            "printf 'p10\\nf3\\nd0xa\\nn/h/helper.sock\\nf4\\nd0xb\\nn/h/helper.sock\\n'",
        );
        let t = Instant::now();
        // A generous budget: under a loaded test run, starting `sh` alone can
        // take most of a second.
        let n = other_clients_with(
            &lsof,
            Path::new("/h/helper.sock"),
            10,
            Duration::from_millis(2000),
        );
        assert_eq!(n, Some(1), "one connection that is not ours");
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "bounded while it polls"
        );
        // Missing program: unknown.
        assert_eq!(
            other_clients_with(
                &dir.path().join("none"),
                Path::new("/h/helper.sock"),
                10,
                Duration::from_millis(200)
            ),
            None
        );
    }

    #[test]
    fn nothing_listening_is_already_stopped() {
        let dir = tempfile::tempdir().unwrap();
        assert!(SignalStopper.stop(&dir.path().join("none.sock")).is_ok());
    }

    #[test]
    fn never_signals_this_process() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // Serves like a helper: keeps each connection open, never answers.
        let serve = std::thread::spawn(move || {
            let mut open = Vec::new();
            for conn in listener.incoming() {
                match conn {
                    Ok(c) if open.len() < 2 => open.push(c),
                    _ => break,
                }
            }
        });
        let err = SignalStopper.stop(&socket).unwrap_err();
        assert!(
            err.message.starts_with("refusing to stop process"),
            "{}",
            err.message
        );
        drop(UnixStream::connect(&socket));
        serve.join().unwrap();
    }
}
