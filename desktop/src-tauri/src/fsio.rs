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

/// Why [`remove_beneath`] removed nothing.
#[derive(Debug)]
pub enum RemoveError {
    /// `rel` is not a plain relative path (empty, absolute, `..`, `.`).
    NotBeneath,
    /// A folder on the way, or the entry itself, is a link.
    Link,
    /// The entry is not a regular file.
    NotRegular,
    /// The file system said no.
    Io(io::Error),
}

/// The plain names of `rel`, the last one the entry's.
fn beneath_parts(rel: &Path) -> Result<Vec<&std::ffi::OsStr>, RemoveError> {
    let parts = rel
        .components()
        .map(|c| match c {
            std::path::Component::Normal(n) => Ok(n),
            _ => Err(RemoveError::NotBeneath),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if parts.is_empty() {
        return Err(RemoveError::NotBeneath);
    }
    Ok(parts)
}

/// Remove the regular file `root/rel` without following a link on the way:
/// for a folder another party can change meanwhile (a sandbox's `state/`,
/// shared with its guest).
///
/// Unix: `root` is opened, then each folder of `rel` with
/// `openat(O_DIRECTORY | O_NOFOLLOW)` from the one before, the entry is
/// checked with `fstatat(AT_SYMLINK_NOFOLLOW)` and removed with `unlinkat`
/// on the last folder's descriptor: a folder swapped for a link between a
/// check and the remove is refused, never followed.
///
/// Windows: each folder and the entry are checked with `symlink_metadata`
/// (no link, the entry a regular file), then the file is removed by path.
/// Residual risk: a folder swapped for a link (a junction) between the
/// check and the remove is followed; the guest cannot create Windows links
/// in a host folder through the file share, which bounds it.
#[cfg(unix)]
pub fn remove_beneath(root: &Path, rel: &Path) -> Result<(), RemoveError> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    let parts = beneath_parts(rel)?;
    let cstr = |b: &[u8]| CString::new(b).map_err(|_| RemoveError::NotBeneath);
    let link_or_io = || {
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::ELOOP) | Some(libc::ENOTDIR) => RemoveError::Link,
            _ => RemoveError::Io(e),
        }
    };
    let root_c = cstr(root.as_os_str().as_bytes())?;
    // SAFETY: a valid NUL-terminated path; the result is checked.
    let fd = unsafe {
        libc::open(
            root_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(link_or_io());
    }
    // SAFETY: `fd` was just opened and is owned here.
    let mut dir = unsafe { OwnedFd::from_raw_fd(fd) };
    let (name, folders) = parts.split_last().ok_or(RemoveError::NotBeneath)?;
    for folder in folders {
        let c = cstr(folder.as_bytes())?;
        // SAFETY: `dir` is an open folder, `c` a NUL-terminated name.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(link_or_io());
        }
        // SAFETY: as above.
        dir = unsafe { OwnedFd::from_raw_fd(fd) };
    }
    let c = cstr(name.as_bytes())?;
    // SAFETY: a zeroed `stat` is a valid out-buffer for `fstatat`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `dir` is open, `c` NUL-terminated, `st` writable.
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            c.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(RemoveError::Io(io::Error::last_os_error()));
    }
    match st.st_mode & libc::S_IFMT {
        libc::S_IFREG => {}
        libc::S_IFLNK => return Err(RemoveError::Link),
        _ => return Err(RemoveError::NotRegular),
    }
    // SAFETY: as above; `unlinkat` never follows the last name.
    if unsafe { libc::unlinkat(dir.as_raw_fd(), c.as_ptr(), 0) } != 0 {
        return Err(RemoveError::Io(io::Error::last_os_error()));
    }
    Ok(())
}

/// [`remove_beneath`] on Windows (see its residual risk).
#[cfg(windows)]
pub fn remove_beneath(root: &Path, rel: &Path) -> Result<(), RemoveError> {
    let parts = beneath_parts(rel)?;
    let mut path = root.to_path_buf();
    let is_link = |p: &Path| {
        std::fs::symlink_metadata(p)
            .map(|m| m.file_type().is_symlink())
            .map_err(RemoveError::Io)
    };
    if is_link(&path)? {
        return Err(RemoveError::Link);
    }
    let (name, folders) = parts.split_last().ok_or(RemoveError::NotBeneath)?;
    for folder in folders {
        path.push(folder);
        if is_link(&path)? {
            return Err(RemoveError::Link);
        }
    }
    path.push(name);
    let m = std::fs::symlink_metadata(&path).map_err(RemoveError::Io)?;
    if m.file_type().is_symlink() {
        return Err(RemoveError::Link);
    }
    if !m.file_type().is_file() {
        return Err(RemoveError::NotRegular);
    }
    std::fs::remove_file(&path).map_err(RemoveError::Io)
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

    /// `remove_beneath`: a plain file goes; a final link, a folder on the
    /// way that is a link (as a guest could swap one in) and a path that
    /// leaves the root are refused, and nothing is removed.
    #[cfg(unix)]
    #[test]
    fn remove_beneath_never_follows_a_link() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path();
        std::fs::create_dir_all(r.join("a/b")).unwrap();
        std::fs::write(r.join("a/b/f.jsonl"), "x").unwrap();
        remove_beneath(r, Path::new("a/b/f.jsonl")).unwrap();
        assert!(!r.join("a/b/f.jsonl").exists());
        // A final link: refused, its target kept.
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("t.jsonl");
        std::fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, r.join("a/b/l.jsonl")).unwrap();
        assert!(matches!(
            remove_beneath(r, Path::new("a/b/l.jsonl")),
            Err(RemoveError::Link)
        ));
        assert!(target.exists() && r.join("a/b/l.jsonl").exists());
        // A parent swapped for a link to another folder: refused.
        std::fs::write(outside.path().join("f.jsonl"), "keep").unwrap();
        std::fs::remove_dir_all(r.join("a/b")).unwrap();
        std::os::unix::fs::symlink(outside.path(), r.join("a/b")).unwrap();
        assert!(matches!(
            remove_beneath(r, Path::new("a/b/f.jsonl")),
            Err(RemoveError::Link)
        ));
        assert!(outside.path().join("f.jsonl").exists());
        // Not a plain relative path; not a regular file.
        for rel in ["../x", "/etc/hosts", "", "a/../x"] {
            assert!(
                matches!(
                    remove_beneath(r, Path::new(rel)),
                    Err(RemoveError::NotBeneath)
                ),
                "{rel}"
            );
        }
        assert!(matches!(
            remove_beneath(r, Path::new("a")),
            Err(RemoveError::NotRegular)
        ));
    }
}
