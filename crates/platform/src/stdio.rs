//! Process stderr redirection (used by the TUI to keep native library writes
//! off the alternate screen).
//!
//! Unix duplicates fd 2 and `dup2`s `/dev/null` over it. Windows swaps the
//! process standard-error handle (`SetStdHandle`) for a handle to `NUL`;
//! Rust code, libkrun and child processes that inherit stderr all resolve
//! stderr through that handle.

use std::io;

/// The stderr that was active before [`silence_stderr_saving`]; pass it back
/// to [`restore_stderr`] / [`restore_and_close_stderr`].
#[derive(Debug, Clone, Copy)]
pub struct SavedStderr(imp::Raw);

/// Save the current stderr and point stderr at the null device.
pub fn silence_stderr_saving() -> io::Result<SavedStderr> {
    let saved = imp::save()?;
    imp::silence()?;
    Ok(SavedStderr(saved))
}

/// Point stderr at the null device again (after a [`restore_stderr`]).
pub fn silence_stderr() -> io::Result<()> {
    imp::silence()
}

/// Make the saved stderr current again; the saved copy stays valid.
pub fn restore_stderr(saved: SavedStderr) -> io::Result<()> {
    imp::restore(saved.0)
}

/// Make the saved stderr current again and release the saved copy.
pub fn restore_and_close_stderr(saved: SavedStderr) -> io::Result<()> {
    imp::restore(saved.0)?;
    imp::close(saved.0);
    Ok(())
}

/// True when the current stderr is the null device.
pub fn stderr_is_null() -> io::Result<bool> {
    imp::is_null()
}

#[cfg(unix)]
mod imp {
    use std::io;

    pub type Raw = i32;

    pub fn save() -> io::Result<Raw> {
        let fd = unsafe { libc::dup(libc::STDERR_FILENO) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }

    pub fn silence() -> io::Result<()> {
        let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if null < 0 {
            return Err(io::Error::last_os_error());
        }
        let rc = unsafe { libc::dup2(null, libc::STDERR_FILENO) };
        let err = io::Error::last_os_error();
        unsafe { libc::close(null) };
        if rc < 0 {
            return Err(err);
        }
        Ok(())
    }

    pub fn restore(saved: Raw) -> io::Result<()> {
        if unsafe { libc::dup2(saved, libc::STDERR_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn close(saved: Raw) {
        unsafe { libc::close(saved) };
    }

    fn rdev_of(fd: i32) -> io::Result<(libc::dev_t, libc::dev_t)> {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((st.st_dev, st.st_rdev))
    }

    pub fn is_null() -> io::Result<bool> {
        let null = unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if null < 0 {
            return Err(io::Error::last_os_error());
        }
        let a = rdev_of(null);
        unsafe { libc::close(null) };
        Ok(a? == rdev_of(libc::STDERR_FILENO)?)
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        GetConsoleMode, GetStdHandle, SetStdHandle, STD_ERROR_HANDLE,
    };

    /// The original handle value. It is never closed here: the process owns
    /// its standard handles, and restoring just makes it current again.
    pub type Raw = isize;

    /// One `NUL` handle for the whole process, opened on first use.
    static NUL: AtomicIsize = AtomicIsize::new(0);

    fn nul() -> io::Result<HANDLE> {
        let cur = NUL.load(Ordering::Acquire);
        if cur != 0 {
            return Ok(cur as HANDLE);
        }
        let name: Vec<u16> = "NUL\0".encode_utf16().collect();
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        match NUL.compare_exchange(0, h as isize, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Ok(h),
            Err(other) => {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
                Ok(other as HANDLE)
            }
        }
    }

    pub fn save() -> io::Result<Raw> {
        let h = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(h as isize)
    }

    pub fn silence() -> io::Result<()> {
        let h = nul()?;
        if unsafe { SetStdHandle(STD_ERROR_HANDLE, h) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn restore(saved: Raw) -> io::Result<()> {
        if unsafe { SetStdHandle(STD_ERROR_HANDLE, saved as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn close(_saved: Raw) {}

    pub fn is_null() -> io::Result<bool> {
        let h = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Ok(false);
        }
        if h as isize == NUL.load(Ordering::Acquire) {
            return Ok(true);
        }
        // Another NUL handle: a character device that is not a console.
        let mut mode = 0u32;
        let is_char = unsafe { GetFileType(h) } == FILE_TYPE_CHAR;
        Ok(is_char && unsafe { GetConsoleMode(h, &mut mode) } == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // One test: the redirect is process-wide state.
    #[test]
    fn silence_then_restore_round_trips() {
        let before = stderr_is_null().unwrap();
        let saved = silence_stderr_saving().unwrap();
        assert!(stderr_is_null().unwrap());
        // Writes still succeed while silenced.
        std::io::stderr().write_all(b"hidden\n").unwrap();
        restore_stderr(saved).unwrap();
        assert_eq!(stderr_is_null().unwrap(), before);
        silence_stderr().unwrap();
        assert!(stderr_is_null().unwrap());
        restore_and_close_stderr(saved).unwrap();
        assert_eq!(stderr_is_null().unwrap(), before);
        eprintln!("visible again");
    }
}
