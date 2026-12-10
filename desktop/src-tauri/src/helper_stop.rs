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

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::error::ApiError;
use crate::runtime_mgr;

/// How long the helper gets to exit after `SIGTERM`.
pub const STOP_GRACE: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);

/// Stops the helper on a socket (faked in tests).
pub trait Stopper: Sync {
    /// Stop whatever serves `socket`; `Ok` once nothing accepts there.
    fn stop(&self, socket: &Path) -> Result<(), ApiError>;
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

/// The real [`Stopper`]: `SIGTERM` to the socket's peer, then `SIGKILL`.
pub struct SignalStopper;

impl Stopper for SignalStopper {
    fn stop(&self, socket: &Path) -> Result<(), ApiError> {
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
            (libc::SIGTERM, STOP_GRACE),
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
