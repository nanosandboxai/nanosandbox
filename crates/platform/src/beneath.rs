//! Reading and writing in a folder someone else changes meanwhile (a sandbox's
//! guest, in a shared folder) without ever leaving it: every step goes from an
//! open directory to a name in it, and a link is refused, never followed, also
//! one that was swapped in between two steps.
//!
//! Unix: `openat(O_NOFOLLOW)` and its relatives on directory descriptors.
//! Windows: each directory on the way is held open without
//! `FILE_SHARE_DELETE`, so it can't be renamed or replaced while it is used,
//! and is refused when it is a link of any kind.

use std::collections::HashSet;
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

/// What a guest that shares the folder sees of a name in it: the owner and mode are
/// those it gave, where the host's own cannot be changed to them.
#[cfg(unix)]
#[derive(Debug)]
pub struct Entry {
    /// What the guest takes it for: a device it made is a plain file here.
    pub kind: Kind,
    pub uid: u32,
    pub gid: u32,
    /// The permission bits.
    pub mode: u32,
    /// The time of the last change, in seconds and nanoseconds.
    pub modified: (i64, i64),
    /// How many names it has.
    pub names: u64,
    /// The device and the inode, which tell one file from another.
    pub id: (u64, u64),
    /// The extended attributes, but for those of the host's own system.
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
    /// The open file, when it is one.
    pub file: Option<File>,
}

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

    /// The entry `name`.
    #[cfg(unix)]
    pub fn entry(&self, name: impl AsRef<OsStr>) -> io::Result<Entry> {
        one(name.as_ref())?;
        self.0.entry(name.as_ref())
    }

    /// This directory as an entry.
    #[cfg(unix)]
    pub fn itself(&self) -> io::Result<Entry> {
        self.0.entry(OsStr::new("."))
    }

    /// The names in it, sorted.
    pub fn names(&self) -> io::Result<Vec<OsString>> {
        self.names_up_to(usize::MAX)
    }

    /// The names in it, sorted; more than `max` are an error.
    pub fn names_up_to(&self, max: usize) -> io::Result<Vec<OsString>> {
        let mut names = self.0.names(max.saturating_add(1))?;
        if names.len() > max {
            return Err(io::Error::other(format!("more than {max} names")));
        }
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

    /// Whether the owner of the regular file `name` may run it, as the guest
    /// that shares the folder sees it, which on macOS and Windows is not what the
    /// host's programs see. `None`: nothing says (on Windows, a file that no guest
    /// made or changed the mode of).
    pub fn executable(&self, name: impl AsRef<OsStr>) -> io::Result<Option<bool>> {
        one(name.as_ref())?;
        self.0.executable(name.as_ref())
    }

    /// Have the guest see the regular file `name` as one its owner may run, or
    /// not. An error on a volume that can't keep it (FAT).
    pub fn set_executable(&self, name: impl AsRef<OsStr>, executable: bool) -> io::Result<()> {
        one(name.as_ref())?;
        self.0.set_executable(name.as_ref(), executable)
    }

    /// Set the mode of the regular file `name` (Windows: its read-only mark). Not
    /// through [`Dir::file`]: Windows lets no handle that was opened for reading
    /// change a file's mode or time.
    pub fn set_permissions(
        &self,
        name: impl AsRef<OsStr>,
        mode: std::fs::Permissions,
    ) -> io::Result<()> {
        one(name.as_ref())?;
        self.0.set_permissions(name.as_ref(), mode)
    }

    /// Set when the regular file `name` was changed last; see
    /// [`Dir::set_permissions`].
    pub fn set_modified(
        &self,
        name: impl AsRef<OsStr>,
        time: std::time::SystemTime,
    ) -> io::Result<()> {
        one(name.as_ref())?;
        self.0.set_modified(name.as_ref(), time)
    }

    /// Make `name`, which must not exist, a link to `target`, byte for byte, that
    /// the guest follows (on Windows not one of Windows' own, which most users
    /// can't make).
    pub fn make_link(&self, name: impl AsRef<OsStr>, target: &[u8]) -> io::Result<()> {
        one(name.as_ref())?;
        self.0.make_link(name.as_ref(), target)
    }

    /// The names in it whose link (Windows) or mode (macOS, Windows) the host's own
    /// programs, git among them, may not see. `None`: nothing is known of them.
    /// So it is for a folder with more than 100,000 names.
    pub fn hidden(&self) -> io::Result<Option<HashSet<OsString>>> {
        self.0.hidden(100_000)
    }

    /// Where the link `name` leads, as it is written.
    pub fn read_link(&self, name: impl AsRef<OsStr>) -> io::Result<Vec<u8>> {
        one(name.as_ref())?;
        self.0.read_link(name.as_ref())
    }

    /// Copy the regular file `name`, at most `max` bytes, to `to`, a host path
    /// that does not exist. No space is used where the file system can share it.
    pub fn copy_out(&self, name: impl AsRef<OsStr>, to: &Path, max: u64) -> io::Result<()> {
        let from = self.file(name)?;
        let dir = to.parent().ok_or_else(|| refused("an empty path"))?;
        let name = to.file_name().ok_or_else(|| refused("an empty path"))?;
        copy(from, &Dir::open(dir)?, name, max)
    }

    /// Copy the open file `from`, from its start, at most `max` bytes, to
    /// the new file `name` in here. No space is used where the file system
    /// can share it.
    pub fn copy_from(&self, mut from: File, name: impl AsRef<OsStr>, max: u64) -> io::Result<()> {
        one(name.as_ref())?;
        io::Seek::seek(&mut from, io::SeekFrom::Start(0))?;
        copy(from, self, name.as_ref(), max)
    }

    /// Have the host's file `from` also as `name`, which must not exist, without
    /// using space for it: each keeps its own content when the other changes.
    /// `false`: the file system can't.
    pub fn share_in(&self, from: &Path, name: impl AsRef<OsStr>) -> io::Result<bool> {
        one(name.as_ref())?;
        self.0.share(&File::open(from)?, name.as_ref())
    }

    /// Copy the host's file `from` to `name`, which must not exist (also not as
    /// a link).
    pub fn copy_in(&self, from: &Path, name: impl AsRef<OsStr>) -> io::Result<()> {
        one(name.as_ref())?;
        copy(File::open(from)?, self, name.as_ref(), u64::MAX - 1)
    }

    /// Give the regular file `name` a content of its own: another name it may
    /// have, anywhere, is then another file. It is there, whole, at any time.
    /// `false`: it had no other name.
    pub fn make_own(&self, name: impl AsRef<OsStr>) -> io::Result<bool> {
        self.make_own_up_to(name, u64::MAX - 1)
    }

    /// [`Dir::make_own`] for a file of at most `max` bytes; a larger one is
    /// an error.
    pub fn make_own_up_to(&self, name: impl AsRef<OsStr>, max: u64) -> io::Result<bool> {
        let name = name.as_ref();
        let from = self.file(name)?;
        if imp::names_of(&from)? < 2 {
            return Ok(false);
        }
        let mode = from.metadata()?.permissions();
        let mut tmp = OsString::from("tmp_obj_own_");
        tmp.push(name);
        let _ = self.remove(&tmp);
        let done = copy(from, self, &tmp, max)
            .and_then(|()| self.0.set_permissions(&tmp, mode))
            .and_then(|()| self.rename(&tmp, name));
        if done.is_err() {
            let _ = self.remove(&tmp);
        }
        done.map(|()| true)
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

/// Copy `from` to the new file `name` in `to`, at most `max` bytes.
fn copy(from: File, to: &Dir, name: &OsStr, max: u64) -> io::Result<()> {
    if from.metadata()?.len() > max {
        return Err(io::Error::other(format!("larger than {max} bytes")));
    }
    if to.0.share(&from, name)? {
        return Ok(());
    }
    let mut file = to.0.create(name)?;
    let n = io::copy(&mut io::Read::take(from, max + 1), &mut file)?;
    if n > max {
        drop(file);
        let _ = to.remove(name);
        return Err(io::Error::other(format!("larger than {max} bytes")));
    }
    Ok(())
}

#[cfg(unix)]
mod imp {
    use super::{refused, Entry, Kind};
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

    /// How many names the open file has.
    pub fn names_of(file: &File) -> io::Result<u64> {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink())
    }

    /// The owner and mode a guest gave the open file (`lx::OVERRIDE`), empty when
    /// none did.
    #[cfg(target_os = "macos")]
    fn given_by_guest(file: &File) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; 64];
        // SAFETY: an open file, a NUL-terminated name, and `buf` writable for the
        // length given.
        let n = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                crate::lx::OVERRIDE.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                0,
                0,
            )
        };
        if n >= 0 {
            buf.truncate(n as usize);
            return Ok(buf);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            // None, one that is no such text, or none on this volume.
            Some(libc::ENOATTR | libc::ERANGE | libc::ENOTSUP) => Ok(Vec::new()),
            _ => Err(e),
        }
    }

    /// The bytes of a call that says with no buffer how many there are.
    fn grown(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
        let checked = |n: isize| usize::try_from(n).map_err(|_| io::Error::last_os_error());
        let mut buf = vec![0; checked(call(std::ptr::null_mut(), 0))?];
        if !buf.is_empty() {
            let read = checked(call(buf.as_mut_ptr(), buf.len()))?;
            buf.truncate(read);
        }
        Ok(buf)
    }

    /// The extended attributes of the open `file` that mean something in a guest;
    /// none where the file system has none.
    fn xattrs(file: &OwnedFd) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let fd = file.as_raw_fd();
        // SAFETY (both): an open file, a NUL-terminated name, and a buffer writable
        // for the length given.
        #[cfg(target_os = "macos")]
        let list = |buf: *mut u8, len| unsafe { libc::flistxattr(fd, buf.cast(), len, 0) };
        #[cfg(not(target_os = "macos"))]
        let list = |buf: *mut u8, len| unsafe { libc::flistxattr(fd, buf.cast(), len) };
        let names = match grown(list) {
            Err(e) if e.raw_os_error() == Some(libc::ENOTSUP) => return Ok(Vec::new()),
            names => names?,
        };
        let mut out = Vec::new();
        for name in names.split_inclusive(|b| *b == 0) {
            let name = CStr::from_bytes_with_nul(name).map_err(io::Error::other)?;
            let known = [&b"user."[..], b"security.capability", b"system.posix_acl_"];
            if !known.iter().any(|k| name.to_bytes().starts_with(k)) {
                continue;
            }
            #[cfg(target_os = "macos")]
            let get = |buf: *mut u8, len| unsafe {
                libc::fgetxattr(fd, name.as_ptr(), buf.cast(), len, 0, 0)
            };
            #[cfg(not(target_os = "macos"))]
            let get =
                |buf: *mut u8, len| unsafe { libc::fgetxattr(fd, name.as_ptr(), buf.cast(), len) };
            out.push((name.to_bytes().to_vec(), grown(get)?));
        }
        Ok(out)
    }

    fn kind_of(mode: u32) -> Kind {
        match mode & u32::from(libc::S_IFMT) {
            m if m == u32::from(libc::S_IFREG) => Kind::File {
                exec: mode & 0o100 != 0,
            },
            m if m == u32::from(libc::S_IFDIR) => Kind::Dir,
            m if m == u32::from(libc::S_IFLNK) => Kind::Link,
            _ => Kind::Other,
        }
    }

    impl Dir {
        pub fn entry(&self, name: &OsStr) -> io::Result<Entry> {
            let seen = self.kind(name)?;
            // A link itself can only be opened on macOS; elsewhere it has no
            // attributes that a user sets.
            let how = match seen {
                Kind::Dir => Some(DIR),
                Kind::File { .. } => {
                    Some(libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                }
                #[cfg(target_os = "macos")]
                Kind::Link => Some(libc::O_RDONLY | libc::O_SYMLINK | libc::O_CLOEXEC),
                // Not opened: a pipe or a device could wait.
                _ => None,
            };
            let name = c(name)?;
            let open = how.map(|how| self.at(&name, how, 0)).transpose()?;
            // SAFETY: a zeroed `stat` is a valid out-buffer.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: an open file, or an open directory and a NUL-terminated name;
            // `st` is writable.
            check(unsafe {
                match &open {
                    Some(fd) => libc::fstat(fd.as_raw_fd(), &mut st),
                    None => libc::fstatat(
                        self.0.as_raw_fd(),
                        name.as_ptr(),
                        &mut st,
                        libc::AT_SYMLINK_NOFOLLOW,
                    ),
                }
            })?;
            let mut attributes = open.as_ref().map(xattrs).transpose()?.unwrap_or_default();
            let given = attributes
                .iter()
                .position(|(n, _)| n == crate::lx::OVERRIDE.to_bytes())
                .map(|at| attributes.swap_remove(at).1)
                .unwrap_or_default();
            let [uid, gid, mode] = crate::lx::override_parts(&given);
            let own = u32::from(st.st_mode);
            let kind = match mode.map(|m| m & u32::from(libc::S_IFMT)) {
                // A device, a pipe or a socket the guest made is a file here.
                Some(given) if given != 0 && kind_of(own) != Kind::Dir => {
                    kind_of(given | (own & 0o100))
                }
                _ => kind_of(own),
            };
            Ok(Entry {
                kind,
                uid: uid.unwrap_or(st.st_uid),
                gid: gid.unwrap_or(st.st_gid),
                mode: mode.unwrap_or(own) & 0o7777,
                modified: (st.st_mtime, st.st_mtime_nsec),
                names: st.st_nlink as u64,
                // (The device is an `i32` on macOS.)
                #[allow(clippy::unnecessary_cast)]
                id: (st.st_dev as u64, st.st_ino),
                xattrs: attributes,
                file: open
                    .filter(|_| matches!(kind_of(own), Kind::File { .. }))
                    .map(File::from),
            })
        }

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

        /// Set the permissions of the file `name` (`fchmod` on a read-only
        /// descriptor of it).
        pub fn set_permissions(&self, name: &OsStr, mode: std::fs::Permissions) -> io::Result<()> {
            self.file(name)?.set_permissions(mode)
        }

        pub fn set_modified(&self, name: &OsStr, time: std::time::SystemTime) -> io::Result<()> {
            self.file(name)?.set_modified(time)
        }

        pub fn executable(&self, name: &OsStr) -> io::Result<Option<bool>> {
            use std::os::unix::fs::PermissionsExt;
            let file = self.file(name)?;
            #[cfg(target_os = "macos")]
            if let Some(runs) = crate::lx::override_executable(&given_by_guest(&file)?) {
                return Ok(Some(runs));
            }
            Ok(Some(file.metadata()?.permissions().mode() & 0o100 != 0))
        }

        pub fn set_executable(&self, name: &OsStr, executable: bool) -> io::Result<()> {
            use std::os::unix::fs::PermissionsExt;
            let file = self.file(name)?;
            let mode = crate::lx::with_run_bits(file.metadata()?.permissions().mode(), executable);
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            #[cfg(target_os = "macos")]
            if let Some(text) = crate::lx::override_with(&given_by_guest(&file)?, executable) {
                // SAFETY: an open file, a NUL-terminated name, and `text` readable
                // for the length given.
                check(unsafe {
                    libc::fsetxattr(
                        file.as_raw_fd(),
                        crate::lx::OVERRIDE.as_ptr(),
                        text.as_ptr().cast(),
                        text.len(),
                        0,
                        0,
                    )
                })?;
            }
            Ok(())
        }

        pub fn make_link(&self, name: &OsStr, target: &[u8]) -> io::Result<()> {
            let (name, to) = (c(name)?, c(OsStr::from_bytes(target))?);
            // SAFETY: an open directory and NUL-terminated names.
            check(unsafe { libc::symlinkat(to.as_ptr(), self.0.as_raw_fd(), name.as_ptr()) })
                .map(|_| ())
        }

        #[cfg(not(target_os = "macos"))]
        pub fn hidden(&self, _: usize) -> io::Result<Option<super::HashSet<OsString>>> {
            Ok(None)
        }

        /// Those a guest gave an owner or a mode. By path, which is a third of the
        /// time that opening each takes: the answer only says where to look, and
        /// that is done by handle.
        #[cfg(target_os = "macos")]
        pub fn hidden(&self, max: usize) -> io::Result<Option<super::HashSet<OsString>>> {
            let names = self.names(max + 1)?;
            if names.len() > max {
                return Ok(None);
            }
            let mut path = vec![0u8; libc::PATH_MAX as usize];
            // SAFETY: an open directory, and `path` writable for `PATH_MAX`.
            check(unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) })?;
            let end = path.iter().position(|b| *b == 0).unwrap_or(0);
            path.truncate(end);
            path.push(b'/');
            let folder = path.len();
            let mut out = super::HashSet::new();
            for name in names {
                path.truncate(folder);
                path.extend(name.as_bytes());
                path.push(0);
                // SAFETY: NUL-terminated names; no buffer, so only its length.
                let n = unsafe {
                    libc::getxattr(
                        path.as_ptr().cast(),
                        crate::lx::OVERRIDE.as_ptr(),
                        std::ptr::null_mut(),
                        0,
                        0,
                        libc::XATTR_NOFOLLOW,
                    )
                };
                if n > 0 {
                    out.insert(name);
                }
            }
            Ok(Some(out))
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

        /// At most `max` of them.
        pub fn names(&self, max: usize) -> io::Result<Vec<OsString>> {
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
            while out.len() < max {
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

        /// Make `name` a file that shares the content of `from`; `false`
        /// where the file system can't.
        #[cfg(target_os = "macos")]
        pub fn share(&self, from: &File, name: &OsStr) -> io::Result<bool> {
            let name = c(name)?;
            // Not where a link of that name points, which may not exist yet. A
            // system that does not know it says no, and the file is copied.
            const CLONE_NOFOLLOW_ANY: u32 = 0x0008;
            // SAFETY: an open file, an open directory and a NUL-terminated
            // name, which must not exist.
            let done = unsafe {
                libc::fclonefileat(
                    from.as_raw_fd(),
                    self.0.as_raw_fd(),
                    name.as_ptr(),
                    CLONE_NOFOLLOW_ANY,
                )
            };
            let e = io::Error::last_os_error();
            match done {
                0 => Ok(true),
                _ if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
                _ => Ok(false),
            }
        }

        /// See the macOS variant.
        #[cfg(target_os = "linux")]
        pub fn share(&self, from: &File, name: &OsStr) -> io::Result<bool> {
            let to = self.create(name)?;
            // SAFETY: two open files.
            let done = unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) };
            if done != 0 {
                self.remove(name)?;
            }
            Ok(done == 0)
        }

        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        pub fn share(&self, _: &File, _: &OsStr) -> io::Result<bool> {
            Ok(false)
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
    use crate::fs_windows;
    use std::ffi::{OsStr, OsString};
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_READ_EA, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_WRITE_ATTRIBUTES, FILE_WRITE_EA,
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
        handle: File,
        _above: Option<Arc<Held>>,
    }

    /// How many names the open file has.
    pub fn names_of(file: &File) -> io::Result<u64> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        // SAFETY: plain data; all-zero is a valid value.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: an open file and a writable buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(u64::from(info.nNumberOfLinks))
    }

    impl Dir {
        fn hold(path: PathBuf, above: Option<Arc<Held>>) -> io::Result<Self> {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            if fs_windows::is_link(&handle)? {
                return Err(refused("a link"));
            }
            if !handle.metadata()?.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            Ok(Dir {
                path,
                held: Arc::new(Held {
                    handle,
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
            fs_windows::open_nofollow(&self.path.join(name))
        }

        /// Set the attributes of the file `name` (its read-only mark): through
        /// a handle opened for them, since one opened for reading can't
        /// change them (`Access is denied`).
        pub fn set_permissions(&self, name: &OsStr, mode: std::fs::Permissions) -> io::Result<()> {
            self.itself(name, FILE_WRITE_ATTRIBUTES)?
                .set_permissions(mode)
        }

        pub fn set_modified(&self, name: &OsStr, time: std::time::SystemTime) -> io::Result<()> {
            self.itself(name, FILE_WRITE_ATTRIBUTES)?.set_modified(time)
        }

        pub fn create(&self, name: &OsStr) -> io::Result<File> {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.path.join(name))
        }

        pub fn kind(&self, name: &OsStr) -> io::Result<Kind> {
            let path = self.path.join(name);
            let m = std::fs::symlink_metadata(&path)?;
            // Not each is a link: one of OneDrive, or a deduplicated one, is a file.
            if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                let itself = OpenOptions::new()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)?;
                if fs_windows::is_link(&itself)? {
                    return Ok(Kind::Link);
                }
                if fs_windows::is_socket(&itself)? {
                    return Ok(Kind::Other);
                }
            }
            Ok(if m.is_dir() {
                Kind::Dir
            } else if m.is_file() {
                Kind::File { exec: false }
            } else {
                Kind::Other
            })
        }

        /// At most `max` of them.
        pub fn names(&self, max: usize) -> io::Result<Vec<OsString>> {
            std::fs::read_dir(&self.path)?
                .take(max)
                .map(|e| e.map(|e| e.file_name()))
                .collect()
        }

        pub fn read_link(&self, name: &OsStr) -> io::Result<Vec<u8>> {
            let path = self.path.join(name);
            let f = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            // One the guest made, else Windows' own.
            match crate::lx::link_target(&fs_windows::reparse_point(&f)?) {
                Some(to) => to,
                None => {
                    let to = std::fs::read_link(&path)?;
                    Ok(to.to_string_lossy().replace('\\', "/").into_bytes())
                }
            }
        }

        /// The file `name` itself, open for `access`.
        fn itself(&self, name: &OsStr, access: u32) -> io::Result<File> {
            let f = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | access)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(self.path.join(name))?;
            match fs_windows::is_link(&f)? || !f.metadata()?.is_file() {
                true => Err(refused("what is not a regular file")),
                false => Ok(f),
            }
        }

        pub fn executable(&self, name: &OsStr) -> io::Result<Option<bool>> {
            fs_windows::executable(&self.itself(name, FILE_READ_EA)?)
        }

        pub fn set_executable(&self, name: &OsStr, executable: bool) -> io::Result<()> {
            fs_windows::set_executable(&self.itself(name, FILE_WRITE_EA)?, executable)
        }

        pub fn make_link(&self, name: &OsStr, target: &[u8]) -> io::Result<()> {
            let f = self.create(name)?;
            let done = fs_windows::make_link(&f, target);
            drop(f);
            if done.is_err() {
                let _ = self.remove(name);
            }
            done
        }

        /// Those with extended attributes, and those that are reparse points,
        /// from the listing alone.
        pub fn hidden(&self, max: usize) -> io::Result<Option<super::HashSet<OsString>>> {
            fs_windows::names_with_more(&self.held.handle, max)
        }

        pub fn share(&self, _: &File, _: &OsStr) -> io::Result<bool> {
            Ok(false)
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
        assert!(b.names_up_to(1).is_ok() && b.names_up_to(0).is_err());
        assert_eq!(root.kind("a").unwrap(), Kind::Dir);
        assert!(matches!(b.kind("f").unwrap(), Kind::File { exec: false }));
        b.create("g", b"new").unwrap();
        assert!(b.create("g", b"again").is_err());
        b.rename("g", "f").unwrap();
        assert_eq!(std::fs::read(t.path().join("a/b/f")).unwrap(), b"new");
        let copy = t.path().join("copy");
        assert!(b.copy_out("f", &copy, 2).is_err() && !copy.exists());
        b.copy_out("f", &copy, 3).unwrap();
        assert!(b.copy_out("f", &copy, 3).is_err(), "it exists");
        assert_eq!(std::fs::read(t.path().join("copy")).unwrap(), b"new");
        // From an open file, whatever was read of it, into a new name only.
        let mut open = b.file("f").unwrap();
        io::Read::read_exact(&mut open, &mut [0u8; 2]).unwrap();
        root.copy_from(open, "copy2", 3).unwrap();
        assert_eq!(std::fs::read(t.path().join("copy2")).unwrap(), b"new");
        assert!(root.copy_from(b.file("f").unwrap(), "copy2", 3).is_err());
        // A file with two names becomes two files.
        std::fs::hard_link(t.path().join("a/b/f"), t.path().join("other")).unwrap();
        assert!(b.make_own("f").unwrap() && !b.make_own("f").unwrap());
        std::fs::write(t.path().join("a/b/f"), "changed").unwrap();
        assert_eq!(std::fs::read(t.path().join("other")).unwrap(), b"new");
        assert_eq!(b.names().unwrap(), ["f"]);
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

    /// On Windows this is what a sandbox's guest stores on a share; the links are
    /// made and read without Developer Mode.
    #[test]
    fn links_and_modes_are_what_the_guest_has() {
        let t = tempfile::tempdir().unwrap();
        let dir = Dir::open(t.path()).unwrap();
        dir.create("run.sh", b"x").unwrap();
        dir.create("plain", b"x").unwrap();
        dir.set_executable("run.sh", true).unwrap();
        assert_eq!(dir.executable("run.sh").unwrap(), Some(true));
        assert_ne!(dir.executable("plain").unwrap(), Some(true));
        assert_eq!(dir.read("run.sh", 9).unwrap(), b"x");
        for (name, to) in [
            ("near", "plain"),
            ("up", "../a b/\u{e9}"),
            ("abs", "/usr/bin/env"),
        ] {
            dir.make_link(name, to.as_bytes()).unwrap();
            assert_eq!(dir.kind(name).unwrap(), Kind::Link);
            assert_eq!(dir.read_link(name).unwrap(), to.as_bytes());
            assert!(dir.make_link(name, b"again").is_err());
            assert!(is_refusal(&dir.file(name).unwrap_err()));
        }
        let hidden = dir.hidden().unwrap();
        if cfg!(target_os = "macos") {
            // (Made by the host here, so nothing beside the files.)
            assert_eq!(hidden, Some(HashSet::new()));
        } else if cfg!(windows) {
            let mut hidden: Vec<_> = hidden.unwrap().into_iter().collect();
            hidden.sort();
            assert_eq!(hidden, ["abs", "near", "run.sh", "up"]);
        } else {
            assert_eq!(hidden, None);
        }
        dir.set_executable("run.sh", false).unwrap();
        assert_eq!(dir.executable("run.sh").unwrap(), Some(false));
        // What a guest gave it counts, not the file's own mode.
        #[cfg(target_os = "macos")]
        {
            let set = std::process::Command::new("xattr")
                .args(["-w", "user.containers.override_stat", "1000:20:0100755"])
                .arg(t.path().join("run.sh"))
                .status();
            assert!(set.unwrap().success());
            assert_eq!(dir.executable("run.sh").unwrap(), Some(true));
            let hidden = dir.hidden().unwrap().unwrap();
            assert_eq!(hidden, HashSet::from(["run.sh".into()]));
            dir.set_executable("run.sh", false).unwrap();
            assert_eq!(dir.executable("run.sh").unwrap(), Some(false));
        }
        dir.remove("abs").unwrap();
        assert!(dir.kind("abs").is_err());
    }

    #[test]
    fn a_files_mode_and_time_are_set_by_its_name() {
        use std::time::{Duration, SystemTime};
        let t = tempfile::tempdir().unwrap();
        let dir = Dir::open(t.path()).unwrap();
        dir.create("f", b"x").unwrap();
        let meta = || dir.file("f").unwrap().metadata().unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let (open, mut fixed) = (meta().permissions(), meta().permissions());
        fixed.set_readonly(true);
        dir.set_permissions("f", fixed).unwrap();
        // Also of a file that is read-only.
        dir.set_modified("f", old).unwrap();
        assert!(meta().permissions().readonly());
        assert_eq!(meta().modified().unwrap(), old);
        dir.set_permissions("f", open).unwrap();
        assert!(!meta().permissions().readonly());
        assert_eq!(dir.read("f", 9).unwrap(), b"x");
        // Why it is by name.
        #[cfg(windows)]
        {
            let e = dir.file("f").unwrap().set_modified(old).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        }
        dir.make_link("link", b"f").unwrap();
        let e = dir.set_modified("link", SystemTime::now()).unwrap_err();
        assert!(is_refusal(&e), "{e}");
        assert!(dir.set_permissions("link", meta().permissions()).is_err());
        assert_eq!(meta().modified().unwrap(), old);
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
        assert!(root.copy_out("f", &t.path().join("copy"), 100).is_err());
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

    /// A link where a file is to be made, to a file that exists or not: nothing
    /// is written where it points, however the file comes there.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_way_leads_nowhere() {
        let tmp = tempfile::tempdir().unwrap();
        let (inside, outside) = (tmp.path().join("in"), tmp.path().join("out"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let source = tmp.path().join("source");
        std::fs::write(&source, "content").unwrap();
        let there = outside.join("there");
        std::fs::write(&there, "theirs").unwrap();
        let dir = Dir::open(&inside).unwrap();
        for (n, to) in [outside.join("new"), there.clone()].iter().enumerate() {
            let link = format!("link{n}");
            std::os::unix::fs::symlink(to, inside.join(&link)).unwrap();
            let shared = dir.share_in(&source, &link);
            assert!(shared.is_err() || shared.is_ok_and(|s| !s), "{to:?}");
            assert!(dir.copy_in(&source, &link).is_err(), "{to:?}");
            let file = std::fs::File::open(&source).unwrap();
            assert!(copy(file, &dir, OsStr::new(&link), 1 << 20).is_err());
        }
        assert!(!outside.join("new").exists());
        assert_eq!(std::fs::read_to_string(&there).unwrap(), "theirs");
        // Where there is none, it is made.
        dir.copy_in(&source, "plain").unwrap();
        assert_eq!(
            std::fs::read_to_string(inside.join("plain")).unwrap(),
            "content"
        );
    }
}
