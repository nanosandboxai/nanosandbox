//! Reading and writing in a folder someone else changes meanwhile (a sandbox's
//! guest, in a shared folder) without ever leaving it: every step goes from an
//! open directory to a name in it, and a link is refused, never followed, also
//! one that was swapped in between two steps.
//!
//! Unix: `openat(O_NOFOLLOW)` and its relatives on directory descriptors.
//! Windows: each directory on the way is held open without
//! `FILE_SHARE_DELETE`, so it can't be renamed or replaced while it is used,
//! and is refused when it is a link of any kind.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::path::{Component, Path};

/// What a name in a [`Dir`] is. Links are not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A regular file; `exec`: its owner may run it (never on Windows).
    File {
        exec: bool,
    },
    Dir,
    Link,
    Other,
}

/// An open directory.
#[derive(Debug)]
pub struct Dir(imp::Dir);

fn refused(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, format!("refusing {what}"))
}

/// Whether `e` says that a name was refused because it is a link or not what
/// was asked for (a file in place of a folder).
pub fn is_refusal(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::NotADirectory
    )
}

/// One name, not a path.
fn one(name: &OsStr) -> io::Result<()> {
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(n)), None) if n == name => Ok(()),
        _ => Err(refused("a name that is a path")),
    }
}

impl Dir {
    /// The directory at `path`, which must not be a link itself. The folders
    /// above it are followed: they must be the host's.
    pub fn open(path: &Path) -> io::Result<Self> {
        imp::Dir::open(path).map(Dir)
    }

    /// The directory `name` in this one.
    pub fn dir(&self, name: impl AsRef<OsStr>) -> io::Result<Self> {
        one(name.as_ref())?;
        self.0.dir(name.as_ref()).map(Dir)
    }

    /// The directory at `rel` below this one (this one again when empty).
    pub fn walk(&self, rel: &Path) -> io::Result<Self> {
        let mut at = Dir(self.0.again()?);
        for part in rel.components() {
            match part {
                Component::Normal(n) => at = at.dir(n)?,
                Component::CurDir => {}
                _ => return Err(refused("a path that leaves the folder")),
            }
        }
        Ok(at)
    }

    /// The directory of `rel`'s last name, and that name.
    pub fn parent<'a>(&self, rel: &'a Path) -> io::Result<(Self, &'a OsStr)> {
        let name = rel.file_name().ok_or_else(|| refused("an empty path"))?;
        Ok((self.walk(rel.parent().unwrap_or(Path::new("")))?, name))
    }

    pub fn kind(&self, name: impl AsRef<OsStr>) -> io::Result<Kind> {
        one(name.as_ref())?;
        self.0.kind(name.as_ref())
    }

    /// The names in it, sorted.
    pub fn names(&self) -> io::Result<Vec<OsString>> {
        let mut names = self.0.names()?;
        names.sort();
        Ok(names)
    }

    /// Open the regular file `name` for reading.
    pub fn file(&self, name: impl AsRef<OsStr>) -> io::Result<File> {
        one(name.as_ref())?;
        let f = self.0.file(name.as_ref())?;
        if !f.metadata()?.is_file() {
            return Err(refused("what is not a regular file"));
        }
        Ok(f)
    }

    /// The content of the regular file `name`, at most `max` bytes: a larger
    /// one is an error.
    pub fn read(&self, name: impl AsRef<OsStr>, max: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(self.file(name)?, max + 1), &mut out)?;
        if out.len() as u64 > max {
            return Err(io::Error::other(format!("larger than {max} bytes")));
        }
        Ok(out)
    }

    /// Where the link `name` leads, as it is written.
    pub fn read_link(&self, name: impl AsRef<OsStr>) -> io::Result<Vec<u8>> {
        one(name.as_ref())?;
        self.0.read_link(name.as_ref())
    }

    /// Give the regular file `name` a second name `to`, a host path that does
    /// not exist; copied where that can't be (another disk).
    pub fn link_or_copy(&self, name: impl AsRef<OsStr>, to: &Path) -> io::Result<()> {
        one(name.as_ref())?;
        if self.0.link(name.as_ref(), to).is_ok() {
            // Whatever the name had become by then.
            if std::fs::symlink_metadata(to)?.is_file() {
                return Ok(());
            }
            std::fs::remove_file(to)?;
            return Err(refused("what is not a regular file"));
        }
        let mut from = self.file(name)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)?;
        io::copy(&mut from, &mut file).map(|_| ())
    }

    /// Make the directory `name` if there is nothing of that name, and open it.
    pub fn make_dir(&self, name: impl AsRef<OsStr>) -> io::Result<Self> {
        one(name.as_ref())?;
        match self.0.mkdir(name.as_ref()) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
            _ => self.dir(name),
        }
    }

    /// Create the file `name`, which must not exist, with `bytes` in it.
    pub fn create(&self, name: impl AsRef<OsStr>, bytes: &[u8]) -> io::Result<()> {
        one(name.as_ref())?;
        let mut f = self.0.create(name.as_ref())?;
        io::Write::write_all(&mut f, bytes)
    }

    /// Rename `from` to `to`, both in here, over what `to` was. A link of that
    /// name is replaced, not followed.
    pub fn rename(&self, from: impl AsRef<OsStr>, to: impl AsRef<OsStr>) -> io::Result<()> {
        one(from.as_ref())?;
        one(to.as_ref())?;
        self.0.rename(from.as_ref(), to.as_ref())
    }

    /// Remove `name`, which is no directory. A link itself is removed.
    pub fn remove(&self, name: impl AsRef<OsStr>) -> io::Result<()> {
        one(name.as_ref())?;
        self.0.remove(name.as_ref())
    }
}

#[cfg(unix)]
mod imp {
    use super::{refused, Kind};
    use std::ffi::{CStr, CString, OsStr, OsString};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;

    #[derive(Debug)]
    pub struct Dir(OwnedFd);

    const DIR: libc::c_int =
        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

    fn c(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| refused("a name with a NUL"))
    }

    fn check(r: libc::c_int) -> io::Result<libc::c_int> {
        if r >= 0 {
            return Ok(r);
        }
        let e = io::Error::last_os_error();
        Err(match e.raw_os_error() {
            Some(libc::ELOOP) => refused("a link"),
            _ => e,
        })
    }

    impl Dir {
        fn at(&self, name: &CStr, flags: libc::c_int, mode: libc::c_uint) -> io::Result<OwnedFd> {
            // SAFETY: an open directory and a NUL-terminated name; the new
            // descriptor is owned by the result alone.
            unsafe {
                let fd = check(libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, mode))?;
                Ok(OwnedFd::from_raw_fd(fd))
            }
        }

        pub fn open(path: &Path) -> io::Result<Self> {
            let path = c(path.as_os_str())?;
            // SAFETY: as in `at`.
            unsafe {
                let fd = check(libc::open(path.as_ptr(), DIR))?;
                Ok(Dir(OwnedFd::from_raw_fd(fd)))
            }
        }

        pub fn again(&self) -> io::Result<Self> {
            self.at(c".", DIR, 0).map(Dir)
        }

        pub fn dir(&self, name: &OsStr) -> io::Result<Self> {
            self.at(&c(name)?, DIR, 0).map(Dir)
        }

        pub fn file(&self, name: &OsStr) -> io::Result<File> {
            // Not blocking on a FIFO that has no writer.
            let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
            self.at(&c(name)?, flags, 0).map(File::from)
        }

        pub fn create(&self, name: &OsStr) -> io::Result<File> {
            let flags =
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            self.at(&c(name)?, flags, 0o644).map(File::from)
        }

        pub fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let name = c(name)?;
            // SAFETY: a zeroed `stat` is a valid out-buffer.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: an open directory, a NUL-terminated name, `st` writable.
            check(unsafe {
                libc::fstatat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            })?;
            Ok(match st.st_mode & libc::S_IFMT {
                libc::S_IFREG => Kind::File {
                    exec: st.st_mode & 0o100 != 0,
                },
                libc::S_IFDIR => Kind::Dir,
                libc::S_IFLNK => Kind::Link,
                _ => Kind::Other,
            })
        }

        pub fn names(&self) -> io::Result<Vec<OsString>> {
            use std::os::fd::IntoRawFd;
            // Its own descriptor: the stream takes it, and its position.
            let fd = self.again()?.0.into_raw_fd();
            // SAFETY: `fd` is an open directory the stream owns from here on.
            let stream = unsafe { libc::fdopendir(fd) };
            if stream.is_null() {
                let e = io::Error::last_os_error();
                // SAFETY: the stream was not made, so `fd` is still ours.
                unsafe { libc::close(fd) };
                return Err(e);
            }
            let mut out = Vec::new();
            loop {
                // SAFETY: the stream is open; the entry is read before the
                // next call.
                let entry = unsafe { libc::readdir(stream) };
                if entry.is_null() {
                    break;
                }
                // SAFETY: `d_name` is NUL-terminated.
                let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
                if name != b"." && name != b".." {
                    out.push(OsString::from_vec(name.to_vec()));
                }
            }
            // SAFETY: made above and closed once.
            unsafe { libc::closedir(stream) };
            Ok(out)
        }

        pub fn read_link(&self, name: &OsStr) -> io::Result<Vec<u8>> {
            let name = c(name)?;
            let mut buf = vec![0u8; libc::PATH_MAX as usize];
            // SAFETY: the buffer is writable for the length given.
            let n = unsafe {
                libc::readlinkat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                )
            };
            if n < 0 {
                return Err(io::Error::last_os_error());
            }
            buf.truncate(n as usize);
            Ok(buf)
        }

        pub fn link(&self, name: &OsStr, to: &Path) -> io::Result<()> {
            let (name, to) = (c(name)?, c(to.as_os_str())?);
            // SAFETY: an open directory and two NUL-terminated names. Without
            // AT_SYMLINK_FOLLOW a link is not followed.
            check(unsafe {
                libc::linkat(
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    libc::AT_FDCWD,
                    to.as_ptr(),
                    0,
                )
            })
            .map(|_| ())
        }

        pub fn mkdir(&self, name: &OsStr) -> io::Result<()> {
            let name = c(name)?;
            // SAFETY: an open directory and a NUL-terminated name.
            check(unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o755) }).map(|_| ())
        }

        pub fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
            let (from, to) = (c(from)?, c(to)?);
            let fd = self.0.as_raw_fd();
            // SAFETY: as above.
            check(unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) }).map(|_| ())
        }

        pub fn remove(&self, name: &OsStr) -> io::Result<()> {
            let name = c(name)?;
            // SAFETY: as above; the last name is never followed.
            check(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) }).map(|_| ())
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::{refused, Kind};
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    /// The handles of this directory and those above it, up to the root: while
    /// they are open none of them can be renamed or removed.
    #[derive(Debug)]
    pub struct Dir {
        path: PathBuf,
        held: Arc<Held>,
    }

    #[derive(Debug)]
    struct Held {
        _handle: File,
        _above: Option<Arc<Held>>,
    }

    fn is_link(m: &std::fs::Metadata) -> bool {
        m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    impl Dir {
        fn hold(path: PathBuf, above: Option<Arc<Held>>) -> io::Result<Self> {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            let m = handle.metadata()?;
            if is_link(&m) {
                return Err(refused("a link"));
            }
            if !m.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            Ok(Dir {
                path,
                held: Arc::new(Held {
                    _handle: handle,
                    _above: above,
                }),
            })
        }

        pub fn open(path: &Path) -> io::Result<Self> {
            Self::hold(path.to_path_buf(), None)
        }

        pub fn again(&self) -> io::Result<Self> {
            Ok(Dir {
                path: self.path.clone(),
                held: self.held.clone(),
            })
        }

        pub fn dir(&self, name: &OsStr) -> io::Result<Self> {
            Self::hold(self.path.join(name), Some(self.held.clone()))
        }

        pub fn file(&self, name: &OsStr) -> io::Result<File> {
            let f = OpenOptions::new()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            if is_link(&f.metadata()?) {
                return Err(refused("a link"));
            }
            Ok(f)
        }

        pub fn create(&self, name: &OsStr) -> io::Result<File> {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.path.join(name))
        }

        pub fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let m = std::fs::symlink_metadata(self.path.join(name))?;
            Ok(if is_link(&m) {
                Kind::Link
            } else if m.is_dir() {
                Kind::Dir
            } else if m.is_file() {
                Kind::File { exec: false }
            } else {
                Kind::Other
            })
        }

        pub fn names(&self) -> io::Result<Vec<OsString>> {
            std::fs::read_dir(&self.path)?
                .map(|e| e.map(|e| e.file_name()))
                .collect()
        }

        pub fn read_link(&self, name: &OsStr) -> io::Result<Vec<u8>> {
            let to = std::fs::read_link(self.path.join(name))?;
            Ok(to.to_string_lossy().replace('\\', "/").into_bytes())
        }

        pub fn link(&self, name: &OsStr, to: &Path) -> io::Result<()> {
            // Held against a change of what it is until the link is made.
            let held = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            if is_link(&held.metadata()?) {
                return Err(refused("a link"));
            }
            std::fs::hard_link(self.path.join(name), to)
        }

        pub fn mkdir(&self, name: &OsStr) -> io::Result<()> {
            std::fs::create_dir(self.path.join(name))
        }

        pub fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
            std::fs::rename(self.path.join(from), self.path.join(to))
        }

        pub fn remove(&self, name: &OsStr) -> io::Result<()> {
            std::fs::remove_file(self.path.join(name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_reads_and_writes_beneath() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("a/b")).unwrap();
        std::fs::write(t.path().join("a/b/f"), "text").unwrap();
        let root = Dir::open(t.path()).unwrap();
        let (b, name) = root.parent(Path::new("a/b/f")).unwrap();
        assert_eq!(b.read(name, 10).unwrap(), b"text");
        assert!(b.read(name, 3).is_err(), "too large");
        assert_eq!(b.names().unwrap(), ["f"]);
        assert_eq!(b.names().unwrap(), ["f"], "again");
        assert_eq!(root.kind("a").unwrap(), Kind::Dir);
        assert!(matches!(b.kind("f").unwrap(), Kind::File { exec: false }));
        b.create("g", b"new").unwrap();
        assert!(b.create("g", b"again").is_err());
        b.rename("g", "f").unwrap();
        assert_eq!(std::fs::read(t.path().join("a/b/f")).unwrap(), b"new");
        b.link_or_copy("f", &t.path().join("copy")).unwrap();
        assert_eq!(std::fs::read(t.path().join("copy")).unwrap(), b"new");
        b.remove("f").unwrap();
        assert_eq!(
            b.kind("f").unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        root.make_dir("a").unwrap().make_dir("c").unwrap();
        assert!(t.path().join("a/c").is_dir());
        for path in ["../x", "/x", "a/../.."] {
            assert!(root.walk(Path::new(path)).is_err(), "{path}");
        }
        assert!(root.file("a").is_err() && root.dir("copy").is_err());
        assert!(root.kind("a/b").is_err(), "one name at a time");
    }

    #[cfg(unix)]
    #[test]
    fn it_never_follows_a_link() {
        let t = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("f"), "theirs").unwrap();
        let link = |to: &Path, name: &str| {
            std::os::unix::fs::symlink(to, t.path().join(name)).unwrap();
        };
        link(outside.path(), "d");
        link(&outside.path().join("f"), "f");
        let root = Dir::open(t.path()).unwrap();
        assert!(Dir::open(&t.path().join("d")).is_err());
        assert!(is_refusal(&root.walk(Path::new("d")).unwrap_err()));
        assert!(is_refusal(&root.file("f").unwrap_err()));
        assert_eq!(root.kind("f").unwrap(), Kind::Link);
        assert!(root.link_or_copy("f", &t.path().join("copy")).is_err());
        assert!(!t.path().join("copy").exists());
        // Replaced and removed themselves, never what they lead to.
        root.create("new", b"mine").unwrap();
        root.rename("new", "f").unwrap();
        root.remove("d").unwrap();
        assert_eq!(std::fs::read(outside.path().join("f")).unwrap(), b"theirs");
        assert_eq!(std::fs::read(t.path().join("f")).unwrap(), b"mine");
        // An open directory stays the one that was opened.
        std::fs::create_dir(t.path().join("e")).unwrap();
        std::fs::write(t.path().join("e/f"), "mine").unwrap();
        let e = root.dir("e").unwrap();
        std::fs::rename(t.path().join("e"), t.path().join("moved")).unwrap();
        link(outside.path(), "e");
        assert_eq!(e.read("f", 10).unwrap(), b"mine");
        assert!(root.dir("e").is_err());
    }
}
