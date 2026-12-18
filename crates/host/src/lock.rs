//! Cross-process advisory file locks under `$NANOSB_HOME`.

use std::fs::File;
use std::path::Path;

/// Open (creating if needed) `path` and take an exclusive lock on it
/// (`flock` on Unix, `LockFileEx` on Windows, via
/// [`nanosb_platform::sys::lock_exclusive`]), blocking until it is free. The
/// lock is released when the returned `File` is dropped (or the process
/// exits). Creates the parent directory.
pub fn lock_exclusive(path: &Path) -> std::io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    nanosb_platform::sys::lock_exclusive(path)
}

#[cfg(test)]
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
