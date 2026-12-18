//! Anonymous pipe ends passed by number to a VM driver.
//!
//! The supervisor creates the console pipes and hands the child-side ends to
//! the VM driver as plain integers (`ConsoleSpec`). On Unix the number is the
//! file descriptor. On Windows it is the pipe's `HANDLE` truncated to 32 bits,
//! which Windows documents as safe: 64-bit Windows uses 32-bit handle values
//! for interoperability, so truncating and sign-extending loses nothing.
//!
//! [`stdio_from_id`] duplicates the end, so the caller keeps its own copy and
//! closes it as usual once the child has started.

use std::io;
use std::process::Stdio;

/// The number of a pipe's read end, valid while `pipe` is open.
pub fn reader_id(pipe: &std::io::PipeReader) -> i32 {
    imp::id(pipe)
}

/// The number of a pipe's write end, valid while `pipe` is open.
pub fn writer_id(pipe: &std::io::PipeWriter) -> i32 {
    imp::id(pipe)
}

/// A child-process stdio built from a duplicate of the pipe end `id`
/// (see [`reader_id`] / [`writer_id`]). The original stays open and owned by
/// the caller. Fails if `id` does not name an open handle or descriptor.
pub fn stdio_from_id(id: i32) -> io::Result<Stdio> {
    imp::stdio_from_id(id)
}

#[cfg(unix)]
mod imp {
    use std::io;
    use std::os::fd::{AsRawFd, BorrowedFd};
    use std::process::Stdio;

    pub fn id(p: &impl AsRawFd) -> i32 {
        p.as_raw_fd()
    }

    pub fn stdio_from_id(id: i32) -> io::Result<Stdio> {
        if id < 0 {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        // SAFETY: the fd is only borrowed for the duration of the clone; a
        // closed or invalid fd makes `try_clone_to_owned` fail with EBADF.
        let fd = unsafe { BorrowedFd::borrow_raw(id) };
        Ok(Stdio::from(fd.try_clone_to_owned()?))
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::io::{AsRawHandle, BorrowedHandle, RawHandle};
    use std::process::Stdio;

    pub fn id(p: &impl AsRawHandle) -> i32 {
        p.as_raw_handle() as isize as i32
    }

    pub fn stdio_from_id(id: i32) -> io::Result<Stdio> {
        if id == 0 || id == -1 {
            return Err(io::Error::from_raw_os_error(6)); // ERROR_INVALID_HANDLE
        }
        // Sign-extend back to a pointer-sized handle value.
        let raw = id as isize as RawHandle;
        // SAFETY: borrowed only for DuplicateHandle; an invalid handle makes
        // `try_clone_to_owned` fail with ERROR_INVALID_HANDLE.
        let h = unsafe { BorrowedHandle::borrow_raw(raw) };
        Ok(Stdio::from(h.try_clone_to_owned()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::process::Command;

    /// A child gets the pipe ends by number; data written by the child
    /// arrives on the parent's read end once every write end is closed.
    #[test]
    fn child_writes_through_a_pipe_passed_by_id() {
        let (mut r, w) = std::io::pipe().unwrap();
        let stdout = stdio_from_id(writer_id(&w)).unwrap();
        #[cfg(unix)]
        let mut cmd = {
            let mut c = Command::new("sh");
            c.args(["-c", "printf hello-pipe"]);
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo hello-pipe"]);
            c
        };
        let mut child = cmd.stdout(stdout).spawn().unwrap();
        // `Command` keeps its stdio until dropped; drop it and our original
        // so the child holds the only write end.
        drop(cmd);
        drop(w);
        let mut out = String::new();
        r.read_to_string(&mut out).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(out.trim(), "hello-pipe");
    }

    #[test]
    fn stdin_end_by_id_feeds_the_child() {
        let (r, mut w) = std::io::pipe().unwrap();
        let stdin = stdio_from_id(reader_id(&r)).unwrap();
        let (mut out_r, out_w) = std::io::pipe().unwrap();
        let stdout = stdio_from_id(writer_id(&out_w)).unwrap();
        #[cfg(unix)]
        let mut cmd = Command::new("cat");
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/c", "more"]);
            c
        };
        let mut child = cmd.stdin(stdin).stdout(stdout).spawn().unwrap();
        drop(cmd);
        drop(r);
        drop(out_w);
        w.write_all(b"from-parent\n").unwrap();
        drop(w); // EOF for the child
        let mut out = String::new();
        out_r.read_to_string(&mut out).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(out.trim(), "from-parent");
    }

    #[test]
    fn invalid_ids_are_errors() {
        assert!(stdio_from_id(-1).is_err());
        #[cfg(windows)]
        assert!(stdio_from_id(0).is_err());
    }
}
