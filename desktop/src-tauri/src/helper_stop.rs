//! Stop the `nanosb-runtime` helper that serves this app's socket.
//!
//! The process is found from the socket itself (the peer of a connection to
//! `$NANOSB_HOME/helper.sock`: `LOCAL_PEERPID` on macOS, `SO_PEERCRED` on
//! Linux, `GetNamedPipeServerProcessId` on Windows), so only the helper on
//! this app's `$NANOSB_HOME` is ever signalled, never a process found by
//! name. It gets `SIGTERM` (the helper has no handler: it exits at once)
//! and, if it still serves after [`STOP_GRACE`], `SIGKILL`. On Windows the
//! helper has no stop event, so it is ended with `TerminateProcess` at once.
//!
//! Sandboxes survive: each sandbox's supervisor is detached at start (`setsid`;
//! on Windows a detached process outside the helper's job) and is
//! a separate process the helper only spawned (it keeps no handle, no state
//! in memory — `list` reads `$NANOSB_HOME/sandboxes`), so stopping the helper
//! signals only its own pid. The next helper sees the same sandboxes.
//! Streams proxied through the old helper (terminals, log follows) end and
//! are reopened.

use nanosb_platform::local::LocalStream;
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use nanosb_platform::process::StopKind;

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

/// The pid of the process that accepted a connection on `socket`
/// (`nanosb_platform::local::server_pid`: `LOCAL_PEERPID` on macOS,
/// `SO_PEERCRED` on Linux, `GetNamedPipeServerProcessId` on Windows, where
/// the pipe server's user is checked first).
pub fn peer_pid(socket: &Path) -> std::io::Result<i32> {
    peer(socket).map(|(_, pid)| pid)
}

/// A connection to `socket` and the pid of the process serving it. Keep
/// the stream while acting on the pid: once it is dropped the pid may name
/// another process ([`nanosb_platform::local::server_pid`]).
fn peer(socket: &Path) -> std::io::Result<(LocalStream, i32)> {
    // A server that closes at once can leave nothing to ask: try again.
    let mut last = None;
    for _ in 0..3 {
        let stream = LocalStream::connect(socket)?;
        match nanosb_platform::local::server_pid(&stream) {
            Ok(pid) => {
                let pid = i32::try_from(pid)
                    .map_err(|_| std::io::Error::other(format!("pid {pid} out of range")))?;
                return Ok((stream, pid));
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("no peer")))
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
    // Held until the stop is over, so the pid keeps naming the helper.
    let (held, pid) = peer(socket).map_err(|e| {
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
    for (kind, grace) in [
        (StopKind::Graceful, term_grace),
        (StopKind::Force, Duration::from_secs(2)),
    ] {
        // Windows (where the force follows at once): the helper let go of the
        // held connection, so it has exited and its pid may be another
        // process's now. (Unix: `kill` as before.)
        if cfg!(windows) && kind == StopKind::Force && !crate::force_stop::stream_open(&held) {
            break;
        }
        match send_stop(pid, kind) {
            Ok(()) => {}
            // No stop handler (Windows; the helper installs none): force it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(ApiError::runtime_unavailable(format!(
                    "cannot stop the runtime helper (pid {pid}): {e}"
                )))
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
    if !runtime_mgr::is_listening(socket, probe) {
        return Ok(());
    }
    drop(held);
    Err(ApiError::runtime_unavailable(format!(
        "the runtime helper (pid {pid}) did not stop"
    )))
}

/// `SIGTERM` / `SIGKILL` to `pid`; a process already gone (`ESRCH`) is `Ok`.
#[cfg(unix)]
fn send_stop(pid: i32, kind: StopKind) -> std::io::Result<()> {
    let signal = match kind {
        StopKind::Graceful => libc::SIGTERM,
        StopKind::Force => libc::SIGKILL,
    };
    // SAFETY: plain kill(2) on the pid that serves our socket.
    if unsafe { libc::kill(pid, signal) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e);
        }
    }
    Ok(())
}

/// The stop event (graceful; `NotFound` when the process installed no stop
/// handler, as the helper) or `TerminateProcess` (force). A process already
/// gone is `Ok`.
#[cfg(windows)]
fn send_stop(pid: i32, kind: StopKind) -> std::io::Result<()> {
    match nanosb_platform::process::terminate(pid, kind) {
        Err(e) if kind == StopKind::Force && !nanosb_platform::process::is_alive(pid) => {
            eprintln!("nanosb-desktop: helper {pid} already gone: {e}");
            Ok(())
        }
        other => other,
    }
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
    other_clients_with(
        &run_until,
        Path::new(LSOF),
        socket,
        helper_pid,
        CLIENTS_DEADLINE,
    )
}

/// Runs an `lsof` command until a deadline: its stdout, or `None`
/// ([`run_until`] outside the tests).
type Run<'a> = &'a dyn Fn(std::process::Command, Instant) -> Option<String>;

/// [`other_clients`] with the runner, the `lsof` program and the time
/// budget as seams.
fn other_clients_with(
    run: Run<'_>,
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
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        // lsof exits 1 when a listed pid has no matching file: read anyway.
        // A re-run cut off by the deadline keeps the count already seen
        // (still > 0: the helper is left running either way).
        let Some(text) = run(cmd, deadline) else {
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
        let listener = nanosb_platform::local::LocalListener::bind(&socket).unwrap();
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
    #[cfg(unix)]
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
    #[cfg(unix)]
    fn fake_lsof(dir: &Path, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("lsof");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_lsof_is_killed_and_counts_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let lsof = fake_lsof(dir.path(), "exec sleep 30");
        let t = Instant::now();
        let n = other_clients_with(
            &run_until,
            &lsof,
            Path::new("/h/helper.sock"),
            10,
            Duration::from_millis(300),
        );
        assert_eq!(n, None, "unknown: the helper is left running");
        assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    }

    /// The polling and parsing, with an in-process runner standing in for
    /// `lsof` (no process start, so no load can push it past the deadline).
    #[test]
    fn lsof_output_is_read_through_the_seam() {
        let calls = std::sync::Mutex::new(Vec::<(String, Vec<String>, Instant)>::new());
        let run = |cmd: std::process::Command, deadline: Instant| {
            calls.lock().unwrap().push((
                cmd.get_program().to_string_lossy().into_owned(),
                cmd.get_args()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect(),
                deadline,
            ));
            Some("p10\nf3\nd0xa\nn/h/helper.sock\nf4\nd0xb\nn/h/helper.sock\n".to_string())
        };
        let budget = Duration::from_millis(300);
        let n = other_clients_with(
            &run,
            Path::new("/x/lsof"),
            Path::new("/h/helper.sock"),
            10,
            budget,
        );
        assert_eq!(n, Some(1), "one connection that is not ours");
        let calls = calls.into_inner().unwrap();
        let me = std::process::id();
        assert_eq!(calls[0].0, "/x/lsof");
        assert_eq!(
            calls[0].1,
            [
                "-b",
                "-nP",
                "-w",
                "-a",
                "-U",
                "-F",
                "pfdn",
                "-p",
                &format!("10,{me}")
            ]
        );
        // One deadline for every re-run, and re-runs 100 ms apart until it
        // is near: bounded by the budget.
        assert!(calls.iter().all(|c| c.2 == calls[0].2));
        assert!(
            (1..=(budget.as_millis() / 100) as usize + 1).contains(&calls.len()),
            "{} runs",
            calls.len()
        );
    }

    /// A count of 0 ends the polling at once; a runner that gives nothing
    /// (cannot start, or cut off by the deadline) keeps the count already
    /// seen, unknown when there is none.
    #[test]
    fn polling_stops_at_zero_and_keeps_the_last_count() {
        let sock = Path::new("/h/helper.sock");
        let listen_only = "p10\nf3\nd0xa\nn/h/helper.sock\n";
        let other = "p10\nf3\nd0xa\nn/h/helper.sock\nf4\nd0xb\nn/h/helper.sock\n";
        let script = |outs: Vec<Option<&'static str>>| {
            let outs = std::sync::Mutex::new(outs.into_iter());
            move |_: std::process::Command, _: Instant| {
                outs.lock().unwrap().next().flatten().map(str::to_string)
            }
        };
        let budget = Duration::from_secs(60);
        let run = script(vec![Some(other), Some(listen_only), Some(other)]);
        assert_eq!(
            other_clients_with(&run, Path::new("lsof"), sock, 10, budget),
            Some(0),
            "the connection closed: stop at 0"
        );
        let run = script(vec![Some(other), None]);
        assert_eq!(
            other_clients_with(&run, Path::new("lsof"), sock, 10, budget),
            Some(1),
            "a cut-off re-run keeps the count seen"
        );
        let run = script(vec![None]);
        assert_eq!(
            other_clients_with(&run, Path::new("lsof"), sock, 10, budget),
            None,
            "unknown: the helper is left running"
        );
    }

    /// A program that cannot start counts as unknown (the real runner).
    #[test]
    fn a_missing_lsof_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            other_clients_with(
                &run_until,
                &dir.path().join("none"),
                Path::new("/h/helper.sock"),
                10,
                Duration::from_millis(200)
            ),
            None
        );
    }

    /// Windows: nobody else's connections can be counted, so the quit
    /// policy leaves the helper running.
    #[cfg(windows)]
    #[test]
    fn other_clients_is_unknown_on_windows() {
        assert_eq!(other_clients(Path::new(r"C:\x\helper.sock"), 1), None);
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
        let listener = nanosb_platform::local::LocalListener::bind(&socket).unwrap();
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
        drop(LocalStream::connect(&socket));
        serve.join().unwrap();
    }
}
