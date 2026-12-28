//! Unix implementation of local IPC over Unix domain sockets.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Listens for local connections on a filesystem endpoint.
pub struct LocalListener {
    inner: UnixListener,
    path: PathBuf,
}

impl LocalListener {
    /// Removes a stale endpoint at `path`, binds, restricts access to the current user.
    pub fn bind(path: &Path) -> io::Result<Self> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let inner = UnixListener::bind(path)?;
        if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            // Do not leave a socket behind with the umask's (wider) mode.
            drop(inner);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        Ok(Self {
            inner,
            path: path.to_path_buf(),
        })
    }

    pub fn accept(&self) -> io::Result<LocalStream> {
        self.inner.accept().map(|(s, _)| LocalStream {
            inner: s,
            server: true,
        })
    }

    pub fn incoming(&self) -> Incoming<'_> {
        Incoming { listener: self }
    }
}

impl Drop for LocalListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Iterator over incoming connections; never ends.
pub struct Incoming<'a> {
    listener: &'a LocalListener,
}

impl Iterator for Incoming<'_> {
    type Item = io::Result<LocalStream>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.listener.accept())
    }
}

/// A bidirectional local connection.
pub struct LocalStream {
    inner: UnixStream,
    /// Accepted by a [`LocalListener`] (this process is the server).
    server: bool,
}

/// A connection this process made or was given: not known as a server's.
impl From<UnixStream> for LocalStream {
    fn from(inner: UnixStream) -> Self {
        let server = false;
        Self { inner, server }
    }
}

impl LocalStream {
    pub fn connect(path: &Path) -> io::Result<Self> {
        UnixStream::connect(path).map(|inner| Self {
            inner,
            server: false,
        })
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        self.inner.try_clone().map(|inner| Self {
            inner,
            server: self.server,
        })
    }

    /// Sets the read timeout (`None` blocks indefinitely). An expired
    /// timeout fails the read with `ErrorKind::WouldBlock` on Unix and
    /// `ErrorKind::TimedOut` on Windows; callers must accept both.
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(t)
    }

    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.inner.set_write_timeout(t)
    }

    pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
        self.inner.shutdown(how)
    }

    /// Waits until the stream is readable (data pending or EOF) or
    /// `deadline` passes; `Ok(false)` on timeout. Uses `poll(2)`, so the
    /// read timeout (`SO_RCVTIMEO`) is not touched and nothing is consumed.
    pub fn wait_readable(&self, deadline: Instant) -> io::Result<bool> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            let ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd: self.inner.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid pollfd for the lifetime of the call.
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc > 0 {
                return Ok(true);
            }
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
        }
    }

    /// Copies pending bytes into `buf` without consuming them. Blocks like
    /// a read until at least one byte or EOF (`Ok(0)`) is available.
    pub fn peek(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            // SAFETY: valid fd and buffer for the duration of the call.
            let n = unsafe {
                libc::recv(
                    self.inner.as_raw_fd(),
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    libc::MSG_PEEK,
                )
            };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
    }

    /// Whether the peer has hung up, also behind data that is still unread. Never
    /// blocks and takes nothing, so any clone may ask while another reads. (A peer
    /// that only ended its writing counts too, as its end would be read next.)
    pub fn hung_up(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let end = libc::POLLHUP | libc::POLLRDHUP;
        // Said of a peer that only ended its writing, too.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let end = libc::POLLHUP;
        let mut pfd = libc::pollfd {
            fd: self.inner.as_raw_fd(),
            events: end,
            revents: 0,
        };
        // SAFETY: `pfd` is a valid pollfd for the lifetime of the call.
        let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
        rc > 0 && pfd.revents & (end | libc::POLLERR | libc::POLLNVAL) != 0
    }

    /// Whether the peer is gone for good: one that only ended its writing
    /// ([`Self::hung_up`]) still reads what it is sent.
    pub fn peer_gone(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let mut pfd = libc::pollfd {
                fd: self.inner.as_raw_fd(),
                events: 0,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid pollfd for the lifetime of the call.
            let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
            rc > 0 && pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
        }
        // There poll says the same of both, but the address of one that is gone
        // can't be told any more.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            self.hung_up() && self.inner.peer_addr().is_err()
        }
    }

    /// The effective uid of the process on the other end
    /// (`SO_PEERCRED` on Linux, `getpeereid` elsewhere).
    pub fn peer_uid(&self) -> io::Result<u32> {
        peer_uid(self.inner.as_raw_fd())
    }

    /// Whether the peer runs as the current (real) uid, the only user
    /// allowed on nanosandbox endpoints.
    pub fn peer_is_same_user(&self) -> io::Result<bool> {
        // SAFETY: getuid never fails.
        let ours = unsafe { libc::getuid() };
        Ok(self.peer_uid()? == ours)
    }
}

#[cfg(target_os = "linux")]
fn peer_uid(fd: std::os::fd::RawFd) -> io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred`/`len` are valid for the duration of the call.
    let rc = unsafe {
        libc::getsockopt(
            fd,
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
fn peer_uid(fd: std::os::fd::RawFd) -> io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: out-pointers are valid for the duration of the call.
    let rc = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

/// See [`crate::local::server_pid`]. Only meaningful while the connection
/// is live; use it before dropping the stream.
pub fn server_pid(stream: &LocalStream) -> io::Result<u32> {
    if stream.server {
        return Ok(std::process::id());
    }
    let pid = peer_pid(stream.inner.as_raw_fd())?;
    u32::try_from(pid)
        .ok()
        .filter(|&p| p > 0)
        .ok_or_else(|| io::Error::other(format!("the peer reported no process id ({pid})")))
}

/// Pid of the process that created the peer socket (`LOCAL_PEERPID`).
#[cfg(target_os = "macos")]
fn peer_pid(fd: std::os::fd::RawFd) -> io::Result<libc::pid_t> {
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: a valid fd, and `pid`/`len` describe a writable pid_t.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(pid)
}

/// Pid of the peer at connect/listen time (`SO_PEERCRED`).
#[cfg(target_os = "linux")]
fn peer_pid(fd: std::os::fd::RawFd) -> io::Result<libc::pid_t> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: a valid fd, and `cred`/`len` describe a writable ucred.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(cred.pid)
}

/// No peer-pid socket option is wired up for this Unix.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn peer_pid(_fd: std::os::fd::RawFd) -> io::Result<libc::pid_t> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the peer process id is not available on this platform",
    ))
}

/// Unix-only escape hatch for socket options the seam does not wrap.
impl AsRawFd for LocalStream {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.inner.as_raw_fd()
    }
}

impl Read for LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Read for &LocalStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.inner).read(buf)
    }
}

impl Write for &LocalStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&self.inner).write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        (&self.inner).flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bound_socket_is_user_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let _l = LocalListener::bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn peer_uid_reports_the_connecting_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sock");
        let l = LocalListener::bind(&path).unwrap();
        let client = LocalStream::connect(&path).unwrap();
        let server = l.accept().unwrap();
        let euid = unsafe { libc::geteuid() };
        assert_eq!(server.peer_uid().unwrap(), euid);
        assert_eq!(client.peer_uid().unwrap(), euid);
    }
}
