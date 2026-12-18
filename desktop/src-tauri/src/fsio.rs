//! The file steps every store's atomic write shares, per platform.
//!
//! Unix: new files are created `0600` (or the mode asked for), a temp file
//! replaces its target with `rename(2)` and the directory is `fsync`ed so the
//! rename survives a crash. Windows: there are no modes, so a new file gets
//! `nanosb_platform::sys::restrict_to_user` (a no-op inside the user profile,
//! whose ACL already limits it to the user); the replace is
//! `nanosb_platform::fs::replace_file` (`MoveFileExW` with write-through,
//! retried while a reader holds the target open); a directory cannot be
//! opened for `fsync`, so that step is skipped (the write-through move is
//! durable on its own).

use std::fs::File;
use std::io;
use std::path::Path;

/// `nanosb_platform::sys::restrict_to_user` (it takes paths of any length:
/// the platform passes `\\?\` forms to the ACL calls).
#[cfg(windows)]
pub fn restrict(path: &Path, is_dir: bool) -> io::Result<()> {
    nanosb_platform::sys::restrict_to_user(path, is_dir)
}

/// Create (or truncate) `path` for writing, private to the user: mode 0600
/// on Unix for a file it creates (an existing file keeps its mode).
#[cfg(unix)]
pub fn create_private(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

/// Create (or truncate) `path` for writing; a file it creates is restricted
/// to the user (`restrict_to_user`).
#[cfg(windows)]
pub fn create_private(path: &Path) -> io::Result<File> {
    let existed = std::fs::symlink_metadata(path).is_ok();
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)?;
    if !existed {
        restrict(path, false)?;
    }
    Ok(f)
}

/// Create `path`, which must not exist yet (an entry already there, a link
/// included, is never opened: `AlreadyExists`), with `mode` on Unix
/// (`O_CREAT|O_EXCL|O_NOFOLLOW`).
#[cfg(unix)]
pub fn create_new(path: &Path, mode: u32) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// Create `path`, which must not exist yet (`CREATE_NEW`: an entry already
/// there, a link included, is `AlreadyExists`). A file meant to be private
/// (`mode` without group/other bits) is restricted to the user.
#[cfg(windows)]
pub fn create_new(path: &Path, mode: u32) -> io::Result<File> {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if mode & 0o077 == 0 {
        restrict(path, false)?;
    }
    Ok(f)
}

/// Replace `dst` with the fully written temp file `tmp` (same directory).
#[cfg(unix)]
pub fn rename_into_place(tmp: &Path, dst: &Path) -> io::Result<()> {
    std::fs::rename(tmp, dst)
}

/// Replace `dst` with the fully written temp file `tmp` (same directory):
/// `replace_file`, which waits briefly for a reader holding `dst` open.
#[cfg(windows)]
pub fn rename_into_place(tmp: &Path, dst: &Path) -> io::Result<()> {
    nanosb_platform::fs::replace_file(tmp, dst)
}

/// `fsync` the directory `dir` so a rename in it is durable.
#[cfg(unix)]
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Windows: a directory cannot be opened for `fsync`; the write-through
/// replace already made the rename durable.
#[cfg(windows)]
pub fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

/// Set `path`'s mode to 0600 (Unix) / restrict it to the user (Windows).
#[cfg(unix)]
pub fn make_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// Set `path`'s mode to 0600 (Unix) / restrict it to the user (Windows).
#[cfg(windows)]
pub fn make_private(path: &Path) -> io::Result<()> {
    restrict(path, false)
}

/// Restrict the folder `dir` to the user: mode 0700 (Unix) /
/// `restrict_to_user` (Windows).
#[cfg(unix)]
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Restrict the folder `dir` to the user: mode 0700 (Unix) /
/// `restrict_to_user` (Windows).
#[cfg(windows)]
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    restrict(dir, true)
}

/// The user's home folder as the `HOME` variable gives it (Unix, unset:
/// `None`); on Windows the profile folder (`nanosb_platform::sys::
/// user_home`: `USERPROFILE`), which a GUI app always has.
#[cfg(unix)]
pub fn home_var() -> Option<std::ffi::OsString> {
    std::env::var_os("HOME")
}

/// The user's home folder as the `HOME` variable gives it (Unix, unset:
/// `None`); on Windows the profile folder (`nanosb_platform::sys::
/// user_home`: `USERPROFILE`), which a GUI app always has.
#[cfg(windows)]
pub fn home_var() -> Option<std::ffi::OsString> {
    Some(nanosb_platform::sys::user_home().into_os_string())
}

/// Windows: the roaming application data folder, where Claude Desktop
/// keeps its config (`nanosb_platform::sys::app_data_dir`: the
/// `FOLDERID_RoamingAppData` known folder, else `APPDATA`); `None` elsewhere.
pub fn app_data_dir() -> Option<std::path::PathBuf> {
    nanosb_platform::sys::app_data_dir()
}

/// Tests: a local endpoint that accepts (and drops) every connection on a
/// thread until dropped, as a live supervisor does. A Windows pipe takes one
/// client per `accept`, so a listener nobody accepts on reads as busy.
#[cfg(test)]
pub(crate) struct Served {
    path: std::path::PathBuf,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(test)]
impl Served {
    pub(crate) fn at(path: &Path) -> Self {
        use std::sync::atomic::Ordering;
        let listener = nanosb_platform::local::LocalListener::bind(path).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            for conn in listener.incoming() {
                drop(conn);
                if flag.load(Ordering::SeqCst) {
                    break;
                }
            }
        });
        Self {
            path: path.to_path_buf(),
            stop,
            thread: Some(thread),
        }
    }
}

#[cfg(test)]
impl Drop for Served {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Wake the accept so the thread sees the flag and drops the listener.
        drop(nanosb_platform::local::LocalStream::connect(&self.path));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A path with spaces, non-ASCII and over 260 characters.
    fn long_dir(root: &Path) -> std::path::PathBuf {
        let mut dir = root.join("a b").join("é");
        while dir.as_os_str().len() < 300 {
            dir.push("long component é x");
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_temp_file_replaces_its_target_in_a_long_path() {
        let root = tempfile::tempdir().unwrap();
        let dir = long_dir(root.path());
        let dst = dir.join("settings.json");
        std::fs::write(&dst, "old").unwrap();
        let tmp = dir.join(".settings.json.1.tmp");
        let mut f = create_private(&tmp).unwrap();
        f.write_all(b"new").unwrap();
        f.sync_all().unwrap();
        drop(f);
        rename_into_place(&tmp, &dst).unwrap();
        sync_dir(&dir).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new");
        assert!(!tmp.exists());
    }

    #[test]
    fn create_new_never_opens_an_existing_entry() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("x.tmp");
        create_new(&p, 0o600).unwrap().write_all(b"a").unwrap();
        let err = create_new(&p, 0o600).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
        make_private(&p).unwrap();
    }

    /// Paths over 260 characters (with a space and non-ASCII) are made
    /// private as given: `restrict_to_user` handles their length itself.
    #[cfg(windows)]
    #[test]
    fn long_paths_are_made_private_on_windows() {
        let root = tempfile::tempdir().unwrap();
        let mut dir = root.path().join("a b é");
        while dir.as_os_str().len() < 280 {
            dir = dir.join("segment-of-a-long-path");
        }
        std::fs::create_dir_all(&dir).unwrap();
        make_private_dir(&dir).unwrap();
        let p = dir.join("f.json");
        assert!(p.as_os_str().len() > 260);
        create_new(&p, 0o600).unwrap().write_all(b"a").unwrap();
        make_private(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
    }

    /// The roaming application data folder: an existing absolute folder on
    /// Windows (the known folder), none elsewhere. Only read, never written.
    #[test]
    fn app_data_dir_is_the_known_folder_on_windows_only() {
        let dir = app_data_dir();
        #[cfg(windows)]
        {
            let dir = dir.expect("the roaming AppData folder");
            assert!(dir.is_absolute() && dir.is_dir(), "{}", dir.display());
        }
        #[cfg(unix)]
        assert_eq!(dir, None);
    }

    #[cfg(unix)]
    #[test]
    fn new_files_are_0600_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("f");
        create_private(&p).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
