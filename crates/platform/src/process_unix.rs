//! Unix process control built on `libc::{kill, setsid, signal}`.

use crate::process::StopKind;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Guard returned by [`own_child`]; empty on Unix.
#[derive(Debug)]
pub struct OwnedChildGuard;

pub fn is_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // kill(pid, 0) sends no signal; EPERM still means the PID exists.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn send(pid: i32, sig: libc::c_int) -> io::Result<()> {
    if pid <= 0 {
        return Err(io::Error::from_raw_os_error(libc::ESRCH));
    }
    if unsafe { libc::kill(pid, sig) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn terminate(pid: i32, kind: StopKind) -> io::Result<()> {
    send(
        pid,
        match kind {
            StopKind::Graceful => libc::SIGTERM,
            StopKind::Force => libc::SIGKILL,
        },
    )
}

pub fn suspend(pid: i32) -> io::Result<()> {
    send(pid, libc::SIGSTOP)
}

pub fn resume(pid: i32) -> io::Result<()> {
    send(pid, libc::SIGCONT)
}

static STOP_FLAG: OnceLock<&'static AtomicBool> = OnceLock::new();

extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    // OnceLock::get is a lock-free atomic load once initialised.
    if let Some(flag) = STOP_FLAG.get() {
        flag.store(true, Ordering::SeqCst);
    }
}

pub fn install_stop_handler(flag: &'static AtomicBool) {
    let _ = STOP_FLAG.set(flag);
    unsafe {
        let handler = handle_stop_signal as extern "C" fn(libc::c_int);
        libc::signal(libc::SIGTERM, handler as libc::sighandler_t);
        libc::signal(libc::SIGINT, handler as libc::sighandler_t);
    }
}

pub fn detach_current_process() {
    unsafe {
        libc::setsid();
    }
}

pub fn configure_detached(_cmd: &mut std::process::Command) {}

pub fn own_child(_child: &std::process::Child) -> io::Result<OwnedChildGuard> {
    Ok(OwnedChildGuard)
}

pub fn contract_exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    match status.signal() {
        Some(sig) => 128 + sig,
        None => status.code().unwrap_or(-1),
    }
}
