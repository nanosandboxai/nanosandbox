//! Control-socket transport hardening and event-driven accept
//! (epic #288: TTY-9 #297, TTY-4 #292).

use std::io::{self, BufRead};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

/// Longest control-protocol line accepted (a request or attach input). A
/// client that sends more without a newline is disconnected instead of
/// growing the supervisor's memory without bound.
pub const MAX_CONTROL_LINE: usize = 1024 * 1024;

/// The effective uid of the process on the other end of a unix socket
/// (`SO_PEERCRED` on Linux, `getpeereid` on macOS).
pub fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred`/`len` are valid for the duration of the call.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut cred as *mut libc::ucred as *mut libc::c_void,
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.uid)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        // SAFETY: out-pointers are valid for the duration of the call.
        let rc = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(uid)
    }
}

/// Whether the peer runs as our own uid (the only user allowed on the
/// control socket).
pub fn peer_is_same_user(stream: &UnixStream) -> io::Result<bool> {
    // SAFETY: getuid never fails.
    let ours = unsafe { libc::getuid() };
    Ok(peer_uid(stream)? == ours)
}

/// `BufRead::read_line`, but fails with `InvalidData` once a line exceeds
/// `max` bytes, without buffering more than that.
pub fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut String, max: usize) -> io::Result<usize> {
    let mut bytes = Vec::new();
    loop {
        let (done, used) = {
            let avail = match r.fill_buf() {
                Ok(a) => a,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if avail.is_empty() {
                (true, 0)
            } else {
                match avail.iter().position(|&b| b == b'\n') {
                    Some(i) => {
                        bytes.extend_from_slice(&avail[..=i]);
                        (true, i + 1)
                    }
                    None => {
                        bytes.extend_from_slice(avail);
                        (false, avail.len())
                    }
                }
            }
        };
        r.consume(used);
        if bytes.len() > max {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("control line longer than {max} bytes"),
            ));
        }
        if done {
            break;
        }
    }
    let n = bytes.len();
    let text = String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "control line is not UTF-8"))?;
    buf.push_str(&text);
    Ok(n)
}

/// A self-pipe that wakes a thread blocked in [`wait_accept`] (shutdown).
pub struct WakePipe {
    rd: OwnedFd,
    wr: OwnedFd,
}

impl WakePipe {
    pub fn new() -> io::Result<Self> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` has room for the two descriptors pipe() returns.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: pipe() returned two fresh descriptors we now own.
        let (rd, wr) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        for fd in [rd.as_raw_fd(), wr.as_raw_fd()] {
            // SAFETY: plain fcntl on descriptors we own.
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                let fl = libc::fcntl(fd, libc::F_GETFL);
                libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
        }
        Ok(Self { rd, wr })
    }

    /// Wake every current and future [`wait_accept`] on this pipe.
    pub fn wake(&self) {
        // SAFETY: one-byte write from a valid buffer; a full pipe is fine
        // (the reader is already awake).
        unsafe { libc::write(self.wr.as_raw_fd(), b"x".as_ptr() as *const libc::c_void, 1) };
    }

    pub fn fd(&self) -> RawFd {
        self.rd.as_raw_fd()
    }
}

/// The supervisor's accept wake pipe (one per process). `None` only if
/// `pipe(2)` failed, in which case accept falls back to polling.
pub fn accept_wake() -> Option<&'static WakePipe> {
    static WAKE: std::sync::OnceLock<Option<WakePipe>> = std::sync::OnceLock::new();
    WAKE.get_or_init(|| WakePipe::new().ok()).as_ref()
}

/// Why [`wait_accept`] returned.
#[derive(Debug, PartialEq, Eq)]
pub enum AcceptWake {
    /// A connection is waiting on the listener.
    Ready,
    /// The wake pipe fired (the supervisor is stopping).
    Woken,
}

/// Block until `listener_fd` has a pending connection or `wake_fd` fires —
/// no polling interval, so a connect is accepted immediately (TTY-4 #292).
pub fn wait_accept(listener_fd: RawFd, wake_fd: RawFd) -> io::Result<AcceptWake> {
    loop {
        let mut fds = [
            libc::pollfd {
                fd: wake_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: listener_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` is a valid array of two pollfds.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if fds[0].revents != 0 {
            return Ok(AcceptWake::Woken);
        }
        if fds[1].revents != 0 {
            return Ok(AcceptWake::Ready);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};

    #[test]
    fn peer_uid_matches_current_euid() {
        let (a, _b) = UnixStream::pair().unwrap();
        assert_eq!(peer_uid(&a).unwrap(), unsafe { libc::geteuid() });
        assert!(peer_is_same_user(&a).unwrap());
    }

    #[test]
    fn read_line_bounded_reads_normal_line() {
        let mut r = BufReader::new(&b"{\"type\":\"ping\"}\nrest"[..]);
        let mut line = String::new();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 16);
        assert_eq!(line, "{\"type\":\"ping\"}\n");
        line.clear();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 4);
        assert_eq!(line, "rest");
        line.clear();
        assert_eq!(read_line_bounded(&mut r, &mut line, 64).unwrap(), 0);
    }

    #[test]
    fn read_line_bounded_rejects_overlong_line() {
        let big = vec![b'a'; 2 * 1024 * 1024];
        let mut r = BufReader::new(&big[..]);
        let mut line = String::new();
        let err = read_line_bounded(&mut r, &mut line, MAX_CONTROL_LINE).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(line.is_empty());
    }

    #[test]
    fn blocked_accept_is_woken_by_wake_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("c.sock")).unwrap();
        let wake = std::sync::Arc::new(WakePipe::new().unwrap());
        let lfd = listener.as_raw_fd();
        let w = wake.clone();
        let t0 = Instant::now();
        let waiter = std::thread::spawn(move || wait_accept(lfd, w.fd()).unwrap());
        std::thread::sleep(Duration::from_millis(20));
        wake.wake();
        assert_eq!(waiter.join().unwrap(), AcceptWake::Woken);
        assert!(t0.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn connect_wakes_accept_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let wake = WakePipe::new().unwrap();
        let mut samples = Vec::new();
        for _ in 0..50 {
            let t0 = Instant::now();
            let _c = UnixStream::connect(&path).unwrap();
            assert_eq!(
                wait_accept(listener.as_raw_fd(), wake.fd()).unwrap(),
                AcceptWake::Ready
            );
            let _ = listener.accept().unwrap();
            samples.push(t0.elapsed());
        }
        samples.sort();
        // Was 0-50 ms with the old non-blocking accept + sleep loop.
        assert!(
            samples[47] < Duration::from_millis(5),
            "p95 {:?}",
            samples[47]
        );
    }
}
