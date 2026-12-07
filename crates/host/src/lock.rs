//! Cross-process advisory file locks (`flock`) under `$NANOSB_HOME`.

use std::fs::File;
use std::path::Path;

/// Open (creating if needed) `path` and take an exclusive `flock` on it,
/// blocking until it is free. The lock is released when the returned `File`
/// is dropped (or the process exits). Creates the parent directory.
#[cfg(unix)]
pub fn lock_exclusive(path: &Path) -> std::io::Result<File> {
    use std::os::unix::io::AsRawFd;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    // SAFETY: `f` owns a valid open descriptor for the duration of the call.
    let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(f)
}

/// Non-unix hosts have no `flock`; the runtime is macOS + Linux only.
#[cfg(not(unix))]
pub fn lock_exclusive(_path: &Path) -> std::io::Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "file locks require a unix host",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn second_locker_waits_for_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/x.lock");
        let first = lock_exclusive(&path).unwrap();
        let acquired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&acquired);
        let p = path.clone();
        let t = std::thread::spawn(move || {
            let _second = lock_exclusive(&p).unwrap();
            flag.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!acquired.load(Ordering::SeqCst), "lock must be exclusive");
        drop(first);
        t.join().unwrap();
        assert!(acquired.load(Ordering::SeqCst));
    }
}
