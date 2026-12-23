//! Minimal AF_VSOCK listener/stream wrapper (Linux guest only).

#![cfg(target_os = "linux")]

use std::io::{self, Read, Write};
use std::os::fd::RawFd;

/// A connected vsock stream.
pub struct VsockStream {
    fd: RawFd,
}

/// A vsock listener bound to a port (guest serves; host connects in).
pub struct VsockListener {
    fd: RawFd,
}

fn make_sockaddr(port: u32, cid: u32) -> libc::sockaddr_vm {
    let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
    addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
    addr.svm_port = port;
    addr.svm_cid = cid;
    addr
}

impl VsockListener {
    /// Bind to `AF_VSOCK` on any CID at `port` and listen for connections.
    pub fn bind(port: u32) -> Result<Self, String> {
        let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(format!("socket(AF_VSOCK): {}", io::Error::last_os_error()));
        }
        let addr = make_sockaddr(port, libc::VMADDR_CID_ANY);
        let ret = unsafe {
            libc::bind(
                fd,
                &addr as *const libc::sockaddr_vm as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
            )
        };
        if ret < 0 {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("bind(vsock:{}): {}", port, e));
        }
        if unsafe { libc::listen(fd, 128) } < 0 {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("listen(vsock:{}): {}", port, e));
        }
        Ok(Self { fd })
    }

    /// Block until a connection arrives; returns it with the peer's CID so
    /// the caller can admit only the host (see `peer::is_host_peer`).
    pub fn accept(&self) -> Result<(VsockStream, u32), String> {
        let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;
        let fd = loop {
            let fd = unsafe {
                libc::accept(
                    self.fd,
                    &mut addr as *mut libc::sockaddr_vm as *mut libc::sockaddr,
                    &mut len,
                )
            };
            if fd >= 0 {
                break fd;
            }
            let e = io::Error::last_os_error();
            if e.kind() != io::ErrorKind::Interrupted {
                return Err(format!("accept(vsock): {}", e));
            }
        };
        Ok((VsockStream { fd }, addr.svm_cid))
    }
}

impl Drop for VsockListener {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

impl VsockStream {
    /// Dial the host (`VMADDR_CID_HOST`) on `port`: libkrun bridges it to a
    /// host unix socket (`krun_add_vsock_port2(listen=false)`).
    pub fn connect_host(port: u32) -> Result<Self, String> {
        let fd = unsafe { libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0) };
        if fd < 0 {
            return Err(format!("socket(AF_VSOCK): {}", io::Error::last_os_error()));
        }
        let addr = make_sockaddr(port, libc::VMADDR_CID_HOST);
        let ret = unsafe {
            libc::connect(
                fd,
                &addr as *const libc::sockaddr_vm as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
            )
        };
        if ret < 0 {
            let e = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(format!("connect(vsock host:{}): {}", port, e));
        }
        Ok(Self { fd })
    }

    /// Bound how long a read may block.
    pub fn set_read_timeout(&self, secs: u64) -> Result<(), String> {
        let tv = libc::timeval {
            tv_sec: secs as _,
            tv_usec: 0,
        };
        let r = unsafe {
            libc::setsockopt(
                self.fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                &tv as *const libc::timeval as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            )
        };
        if r < 0 {
            return Err(format!("SO_RCVTIMEO: {}", io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Duplicate the underlying fd for a second reader/writer.
    pub fn try_clone(&self) -> Result<Self, String> {
        let fd = unsafe { libc::dup(self.fd) };
        if fd < 0 {
            return Err(format!("dup(vsock): {}", io::Error::last_os_error()));
        }
        Ok(Self { fd })
    }
}

impl std::os::fd::AsRawFd for VsockStream {
    fn as_raw_fd(&self) -> RawFd {
        self.fd
    }
}

impl Read for VsockStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
}

impl Write for VsockStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = unsafe { libc::write(self.fd, buf.as_ptr() as *const libc::c_void, buf.len()) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for VsockStream {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}
